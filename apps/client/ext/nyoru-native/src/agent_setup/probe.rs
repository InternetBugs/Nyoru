//! Exercise the bundled stdio server with its actual arguments, never a command read from user settings.
use super::Setup;
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

const FAILED: &str = "MCP 自检失败，请检查本机后台、实例授权和凭据库。";

impl Setup {
    pub(super) async fn probe(&self) -> Result<Value, String> {
        let mut command = Command::new(&self.command);
        command
            .args(self.args())
            .env_remove("NYORU_TOKEN")
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        command.creation_flags(crate::CREATE_NO_WINDOW);
        let mut child = command.spawn().map_err(|_| "无法启动 nyoru mcp。")?;
        let mut input = child.stdin.take().ok_or(FAILED)?;
        let requests = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":nyoru_agent::mcp::VERSIONS[0]}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"whoami"}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"hosts"}}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"tasks"}}),
        ];
        let output = timeout(Duration::from_secs(12), async move {
            for request in requests {
                input.write_all(format!("{request}\n").as_bytes()).await?;
            }
            drop(input);
            child.wait_with_output().await
        })
        .await
        .map_err(|_| "等待 MCP 自检超时。")?
        .map_err(|_| FAILED)?;
        if !output.status.success() {
            return Err(FAILED.into());
        }
        report(&output.stdout, &self.id).ok_or_else(|| FAILED.to_owned())
    }
}

fn report(bytes: &[u8], id: &str) -> Option<Value> {
    let mut replies = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    let mut next = |expected: u64| {
        let mut msg = replies.next()?.ok()?;
        (msg["id"] == expected).then(|| msg["result"].take())
    };
    if next(1)?["serverInfo"]["name"] != "nyoru" {
        return None;
    }
    let tools = next(2)?["tools"]
        .as_array()?
        .iter()
        .map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    let mut read = |expected| {
        let result = next(expected)?;
        let mut reply: Value = serde_json::from_str(result["content"][0]["text"].as_str()?).ok()?;
        (result["isError"] == false && reply["ok"] == true).then(|| reply["data"].take())
    };
    let me = read(3)?;
    if me["instance_id"] != id || me["owner"] != false {
        return None;
    }
    let hosts = read(4)?;
    let tasks = read(5)?;
    Some(
        json!({"id":id, "role":me["role"], "tools":tools, "hosts":hosts.as_array()?.len(), "tasks":tasks.as_array()?.len()}),
    )
}
