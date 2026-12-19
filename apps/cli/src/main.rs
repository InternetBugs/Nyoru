mod mcp;
mod operations;

use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use operations::{Kind, OPERATIONS, REQUEST_ID, operation};
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_INPUT: usize = 4 * 1024 * 1024;

fn cli() -> Command {
    let mut cli = Command::new("nyoru")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Control SSH sessions through the local Nyoru daemon")
        .after_help(concat!(
            "Set NYORU_TOKEN to act as an instance. Only the CLI can use the local owner ",
            "credential when this variable is unset.\nCommands print JSON. Use a unique ",
            "--request-id for each change. Never resend a write with an unknown outcome."
        ))
        .arg_required_else_help(true)
        .subcommand_required(true)
        .arg(
            Arg::new("data-dir")
                .long("data-dir")
                .env("NYORU_HOME")
                .hide_env_values(true)
                .value_parser(value_parser!(PathBuf))
                .value_name("PATH")
                .help("Local daemon data directory"),
        );

    for op in OPERATIONS {
        let mut cmd = Command::new(op.name).about(op.description);
        for field in op.fields {
            let mut arg = Arg::new(field.name)
                .required(!field.optional)
                .help(field.help);
            if field.flag {
                let flag = match field.name {
                    "session_id" => "session-id",
                    name => name,
                };
                arg = arg.long(flag);
            }
            cmd = cmd.arg(arg);
        }
        if op.needs_id() {
            cmd = cmd.arg(
                Arg::new(REQUEST_ID.name)
                    .long("request-id")
                    .value_name("ID")
                    .help("Unique ID for this change. Defaults to a new UUID. Reuse only for the identical request"),
            );
        }
        cli = cli.subcommand(cmd);
    }
    let rpc = Command::new("rpc")
        .about("Send one JSON object with an op field and print the daemon response")
        .arg(
            Arg::new("stdin")
                .long("stdin")
                .action(ArgAction::SetTrue)
                .help("Read one JSON object from standard input until EOF"),
        )
        .arg(
            Arg::new("json")
                .value_name("JSON")
                .help("RPC object, e.g. '{\"op\":\"whoami\"}'"),
        )
        .group(
            ArgGroup::new("source")
                .args(["json", "stdin"])
                .required(true),
        );
    let mcp = Command::new("mcp")
        .about("Serve MCP over stdio with an explicit NYORU_TOKEN for an Agent instance")
        .after_help("One JSON-RPC message per line. No owner fallback. No generic RPC or human takeover tool.");
    cli.subcommand(rpc).subcommand(mcp)
}

fn credential(
    explicit: Result<String, env::VarError>,
    mcp: bool,
    owner: impl FnOnce() -> Result<String>,
) -> Result<String> {
    let token = match explicit {
        Ok(token) => token,
        Err(env::VarError::NotPresent) if !mcp => {
            owner().context("Owner credential unavailable")?
        }
        Err(_) => bail!("Set NYORU_TOKEN to an explicit Agent instance token"),
    };
    ensure!(!token.trim().is_empty(), "Empty credentials are invalid");
    Ok(token)
}

fn request(name: &str, args: &ArgMatches, stdin: impl Read) -> Result<Value> {
    let mut body = if name == "rpc" {
        let mut raw = String::new();
        if args.get_flag("stdin") {
            stdin.take(MAX_INPUT as u64 + 1).read_to_string(&mut raw)?;
        } else {
            raw = args.get_one::<String>("json").unwrap().clone();
        }
        ensure!(raw.len() <= MAX_INPUT, "RPC input exceeds 4 MiB");
        serde_json::from_str::<Value>(&raw).context("Invalid RPC JSON")?
    } else {
        let op = operation(name).context("Unknown command")?;
        let mut body = json!({"op":name});
        for field in op.parameters() {
            let Some(raw) = args.get_one::<String>(field.name) else {
                continue;
            };
            let value = match field.kind {
                Kind::Size | Kind::Counter => json!(
                    raw.parse::<u64>()
                        .with_context(|| format!("Invalid {}", field.name))?
                ),
                Kind::Bool => {
                    let flag = raw.as_str();
                    ensure!(flag == "true" || flag == "false", "Invalid {}", field.name);
                    json!(flag == "true")
                }
                Kind::Id | Kind::Text => json!(raw),
            };
            ensure!(field.valid(&value), "Invalid {}", field.name);
            body[field.name] = value;
        }
        body
    };
    let op = body["op"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("RPC requires an object with a nonempty string op")?;
    if operation(op).is_some_and(|op| op.needs_id()) && body.get(REQUEST_ID.name).is_none() {
        let id = Uuid::new_v4().to_string();
        eprintln!("request_id={id}");
        body[REQUEST_ID.name] = json!(id);
    }
    if let Some(id) = body.get(REQUEST_ID.name) {
        ensure!(REQUEST_ID.valid(id), "Invalid request_id");
    }
    Ok(body)
}

fn unknown_result() -> Value {
    json!({"ok":false, "code":"RESULT_UNKNOWN", "message":"No confirmed daemon response. Check state before continuing. Do not retry writes."})
}

fn contains_credential(value: &Value, credential: &str) -> bool {
    match value {
        Value::String(s) => s.contains(credential),
        Value::Array(values) => values.iter().any(|v| contains_credential(v, credential)),
        Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.contains(credential) || contains_credential(value, credential)),
        _ => false,
    }
}

async fn run(args: &ArgMatches) -> Result<ExitCode> {
    let (name, sub) = args.subcommand().context("Missing command")?;
    let home = args
        .get_one::<PathBuf>("data-dir")
        .cloned()
        .unwrap_or_else(nyoru_protocol::default_home);
    let is_mcp = name == "mcp";
    let token = credential(env::var("NYORU_TOKEN"), is_mcp, || {
        nyoru_protocol::owner_token(&home)
    })?;
    let call = async |body| {
        let reply = nyoru_protocol::call(&home, &token, body).await?;
        // Even a malformed daemon response must not echo the IPC credential.
        ensure!(
            reply["ok"].is_boolean() && !contains_credential(&reply, &token),
            "Invalid daemon response"
        );
        Ok(reply)
    };
    if is_mcp {
        mcp::serve(io::stdin().lock(), io::stdout().lock(), async |body| {
            mcp::agent_call(&call, body).await
        })
        .await?;
        return Ok(ExitCode::SUCCESS);
    }
    let body = request(name, sub, io::stdin().lock())?;
    let reply = call(body).await.unwrap_or_else(|_| unknown_result());
    writeln!(io::stdout().lock(), "{reply}")?;
    Ok(if reply["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = cli().get_matches();
    match run(&args).await {
        Ok(status) => status,
        Err(err) => {
            eprintln!("nyoru: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
