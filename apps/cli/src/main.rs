use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use nyoru_agent::{MAX_INPUT, mcp, operations, unknown_result};
use operations::{Kind, OPERATIONS, REQUEST_ID, operation};
use serde_json::{Value, json};
use uuid::Uuid;
mod pair;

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
        .about("Serve MCP over stdio with NYORU_TOKEN or a desktop-managed instance")
        .arg(Arg::new("instance").long("instance").value_name("ID")
            .help("Use only the system credential saved by the Nyoru desktop wizard"))
        .after_help("One JSON-RPC message per line. No owner fallback. No generic RPC or human takeover tool.");
    // Q34 可选辅助程序：在目标机本地采样，不经过守护进程。
    let helper = Command::new("helper")
        .about("Sample local machine resources and print one JSON line per reading")
        .after_help("Optional companion. The daemon probes 'nyoru helper --once' over SSH to attach extended data to the resources op.")
        .arg(
            Arg::new("once")
                .long("once")
                .action(ArgAction::SetTrue)
                .help("Print one sample and exit"),
        )
        .arg(
            Arg::new("interval")
                .long("interval")
                .value_name("SECONDS")
                .value_parser(value_parser!(u64))
                .help("Keep printing one sample every N seconds"),
        )
        .group(ArgGroup::new("helper_mode").args(["once", "interval"]).required(true));
    let schema =
        Command::new("agent-schema").about("Print the public Agent RPC request schema offline");
    cli.subcommand(pair::command())
        .subcommand(rpc)
        .subcommand(mcp)
        .subcommand(helper)
        .subcommand(schema)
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
    if name == "agent-schema" {
        writeln!(io::stdout().lock(), "{}", operations::agent_schema())?;
        return Ok(ExitCode::SUCCESS);
    }
    // helper 是本地采样工具：不连接守护进程，也不需要任何凭据。
    if name == "helper" {
        let interval = sub.get_one::<u64>("interval").copied();
        loop {
            let sample = helper_payload(sample_machine());
            writeln!(io::stdout().lock(), "{sample}")?;
            if interval.is_none() {
                return Ok(ExitCode::SUCCESS);
            }
            std::thread::sleep(Duration::from_secs(interval.unwrap_or(1).max(1)));
        }
    }
    let home = args
        .get_one::<PathBuf>("data-dir")
        .cloned()
        .unwrap_or_else(nyoru_protocol::default_home);
    let is_mcp = name == "mcp";
    let instance = args
        .subcommand_matches("mcp")
        .and_then(|m| m.get_one::<String>("instance"));
    let token = match instance {
        Some(id) => nyoru_agent::credentials::load(&home, id)?,
        None => credential(env::var("NYORU_TOKEN"), is_mcp, || {
            nyoru_protocol::owner_token(&home)
        })?,
    };
    let call = async |body: Value| {
        let checking_identity = body["op"] == "whoami";
        let reply = nyoru_protocol::call(&home, &token, body).await?;
        // Even a malformed daemon response must not echo the IPC credential.
        ensure!(
            reply["ok"].is_boolean() && !contains_credential(&reply, &token),
            "Invalid daemon response"
        );
        if let Some(id) = instance
            && checking_identity
            && reply["ok"] == true
        {
            ensure!(
                reply["data"]["instance_id"] == *id,
                "Unexpected Agent identity"
            );
        }
        Ok(reply)
    };
    if name == "pair" {
        pair::run(sub, &home, &token).await?;
        return Ok(ExitCode::SUCCESS);
    }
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

// ---- Q34 可选辅助程序：目标机本地采样 ----
// 目标机默认只需 SSH；辅助程序是可选增强。Windows 复用 resources 采样的
// 同款系统调用风格（一次 PowerShell CIM 查询），其余平台直接读 /proc。
// 输出契约：每行一个 JSON：{type:"helper", cpu_percent, mem:{total,used},
// disks:[{mount,total,free}], procs:[{pid,name,cpu_percent}] 按占用降序前 10}。

/// CPU 采样窗口：--once 也要快速返回，200ms 足够算出占用率。
#[cfg(not(windows))]
const HELPER_WINDOW_MS: u64 = 200;

/// 把平台采样结果整形成固定契约：procs 一律按占用降序并截断到前 10。
fn helper_payload(raw: Value) -> Value {
    let mut procs: Vec<(u64, String, f64)> = raw["procs"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|p| {
                    Some((
                        p["pid"].as_u64()?,
                        p["name"].as_str()?.to_string(),
                        p["cpu_percent"].as_f64()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    procs.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    procs.truncate(10);
    json!({
        "type": "helper",
        "cpu_percent": raw["cpu_percent"].as_f64(),
        "mem": {"total": raw["mem"]["total"].as_f64(), "used": raw["mem"]["used"].as_f64()},
        "disks": raw["disks"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|d| {
                        Some(json!({
                            "mount": d["mount"].as_str()?,
                            "total": d["total"].as_f64()?,
                            "free": d["free"].as_f64()?,
                        }))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
        "procs": procs
            .iter()
            .map(|(pid, name, cpu)| json!({"pid": pid, "name": name, "cpu_percent": cpu}))
            .collect::<Vec<_>>(),
    })
}

#[cfg(windows)]
fn sample_machine() -> Value {
    let script = r#"$c=Get-CimInstance Win32_Processor|Measure-Object LoadPercentage -Average
$o=Get-CimInstance Win32_OperatingSystem
$d=Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3'
$p=Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter 'IDProcess>0'
[ordered]@{type='helper';cpu_percent=$c.Average;mem=@{total=[math]::Round($o.TotalVisibleMemorySize/1KB,1);used=[math]::Round(($o.TotalVisibleMemorySize-$o.FreePhysicalMemory)/1KB,1)};disks=@($d|ForEach-Object{@{mount=$_.DeviceID;total=[math]::Round($_.Size/1GB,2);free=[math]::Round($_.FreeSpace/1GB,2)}});procs=@($p|Sort-Object {[double]$_.PercentProcessorTime} -Descending|Select-Object -First 10|ForEach-Object{@{pid=$_.IDProcess;name=$_.Name;cpu_percent=[double]$_.PercentProcessorTime}})}|ConvertTo-Json -Compress -Depth 4"#;
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output();
    let mut raw = match output {
        Ok(out) if out.status.success() => serde_json::from_slice::<Value>(&out.stdout).ok(),
        Ok(_) => None,
        Err(err) => {
            eprintln!("nyoru: {err}");
            None
        }
    }
    .unwrap_or_else(|| {
        eprintln!("nyoru: PowerShell sampling failed");
        json!({})
    });
    // PerfProc 的进程名带 "#1" 实例后缀，去掉更接近真实可执行名。
    if let Some(list) = raw["procs"].as_array().cloned() {
        raw["procs"] = Value::Array(
            list.into_iter()
                .map(|mut p| {
                    if let Some(name) = p["name"].as_str() {
                        p["name"] = json!(name.split('#').next().unwrap_or(name));
                    }
                    p
                })
                .collect(),
        );
    }
    raw
}

#[cfg(not(windows))]
fn sample_machine() -> Value {
    fn cpu_ticks() -> Option<(f64, f64)> {
        let line = std::fs::read_to_string("/proc/stat")
            .ok()?
            .lines()
            .next()?
            .to_string();
        let mut fields = line.split_whitespace();
        fields.next()?;
        let values: Vec<f64> = fields.filter_map(|v| v.parse::<f64>().ok()).collect();
        let total: f64 = values.iter().sum();
        let idle = values.get(3).copied().unwrap_or(0.0)
            + values.get(4).copied().unwrap_or(0.0)
            + values.get(7).copied().unwrap_or(0.0);
        Some((total, total - idle))
    }
    fn proc_ticks() -> Vec<(u64, String, f64)> {
        let mut out = Vec::new();
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return out;
        };
        for entry in dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u64>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some(open) = stat.rfind('(') else {
                continue;
            };
            let Some(close) = stat.rfind(')') else {
                continue;
            };
            let Some(name) = stat.get(open + 1..close) else {
                continue;
            };
            let Some(rest) = stat.get(close + 2..) else {
                continue;
            };
            let mut fields = rest.split_whitespace();
            let (Some(utime), Some(stime)) = (fields.nth(11), fields.next()) else {
                continue;
            };
            let (Ok(utime), Ok(stime)) = (utime.parse::<f64>(), stime.parse::<f64>()) else {
                continue;
            };
            out.push((pid, name.to_string(), utime + stime));
        }
        out
    }
    let first_cpu = cpu_ticks();
    let first_procs = proc_ticks();
    std::thread::sleep(Duration::from_millis(HELPER_WINDOW_MS));
    let second_cpu = cpu_ticks();
    let second_procs = proc_ticks();
    let window_s = HELPER_WINDOW_MS as f64 / 1000.0;
    // 占用率 = 窗口内 CPU 节拍增量占全部节拍的比例；假设 CLK_TCK=100。
    let cpu_percent = match (first_cpu, second_cpu) {
        (Some((t1, b1)), Some((t2, b2))) if t2 > t1 => Some(100.0 * (b2 - b1) / (t2 - t1)),
        _ => None,
    };
    let mut procs: Vec<Value> = second_procs
        .iter()
        .filter_map(|(pid, name, ticks)| {
            let before = first_procs.iter().find(|(p, _, _)| p == pid)?.2;
            Some(json!({
                "pid": pid,
                "name": name,
                "cpu_percent": 100.0 * (ticks - before) / (window_s * 100.0),
            }))
        })
        .collect();
    procs.sort_by(|a, b| {
        b["cpu_percent"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["cpu_percent"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    procs.truncate(10);
    let (mem_total, mem_used) = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .map(|text| {
            let field = |key: &str| {
                text.lines().find(|l| l.starts_with(key)).and_then(|l| {
                    l.split_whitespace()
                        .nth(1)
                        .and_then(|v| v.parse::<f64>().ok())
                })
            };
            let total = field("MemTotal:");
            let available = field("MemAvailable:").or_else(|| field("MemFree:"));
            (
                total.map(|kb| kb / 1024.0),
                total.zip(available).map(|(t, a)| (t - a) / 1024.0),
            )
        })
        .unwrap_or((None, None));
    let disks: Vec<Value> = std::process::Command::new("df")
        .arg("-kP")
        .output()
        .ok()
        .and_then(|out| {
            let text = String::from_utf8_lossy(&out.stdout);
            let list: Vec<Value> = text
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let fields: Vec<&str> = line.split_whitespace().collect();
                    if fields.len() < 6 {
                        return None;
                    }
                    let (Ok(total), Ok(free)) =
                        (fields[1].parse::<f64>(), fields[3].parse::<f64>())
                    else {
                        return None;
                    };
                    if total <= 0.0 {
                        return None;
                    }
                    Some(json!({
                        "mount": fields[fields.len() - 1],
                        "total": total / 1048576.0,
                        "free": free / 1048576.0,
                    }))
                })
                .collect();
            Some(list)
        })
        .unwrap_or_default();
    json!({
        "cpu_percent": cpu_percent,
        "mem": {"total": mem_total, "used": mem_used},
        "disks": disks,
        "procs": procs,
    })
}

#[cfg(test)]
mod tests;
