//! Run the actual binary against a private, fake daemon. No SSH or shared port.
use std::{
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};

use nyoru_protocol::{Envelope, Listener, Service, ok, receive, secret_file, send};
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};
use uuid::Uuid;

fn client(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nyoru"));
    command
        .env_remove("NYORU_TOKEN")
        .env("NYORU_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn pipe(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).await.unwrap();
    child.wait_with_output().await.unwrap()
}

const MCP_INPUT: &[u8] = br#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"mock","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/call","id":2,"params":{"name":"whoami"}}
"#;

async fn check_identity(home: &Path, token: &str) -> Value {
    let output = pipe(client(home).env("NYORU_TOKEN", token).arg("mcp"), MCP_INPUT).await;
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains(token));
    let messages: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(messages.len(), 2);
    serde_json::from_str(
        messages[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn cli_and_mcp_use_distinct_identities_on_local_ipc() {
    let home = std::env::temp_dir().join(format!("nyoru-cli-{}", Uuid::new_v4()));
    let mut listener = Listener::bind(&home, Service::Daemon).unwrap();
    let owner = secret_file(&home, "owner.token", true).unwrap();
    let agent = "mock-agent";
    let mock_owner = owner.clone();
    let daemon = tokio::spawn(async move {
        for token in [mock_owner.as_str(), &mock_owner, agent] {
            let mut peer = listener.accept().await.unwrap();
            let envelope: Envelope = receive(&mut peer, 4096).await.unwrap();
            assert!(envelope.token == token);
            assert_eq!(envelope.request, json!({"op":"whoami"}));
            let instance = if token == agent { "codex" } else { "owner" };
            send(&mut peer, &ok(json!({"instance_id":instance})))
                .await
                .unwrap();
        }
        let mut peer = listener.accept().await.unwrap();
        let envelope: Envelope = receive(&mut peer, 4096).await.unwrap();
        assert!(envelope.token == mock_owner);
        assert_eq!(envelope.request, json!({"op":"status"}));
        send(
            &mut peer,
            &ok(json!({"nested":[format!("identity {mock_owner}")]})),
        )
        .await
        .unwrap();
    });

    timeout(Duration::from_secs(10), async {
        let output = client(&home.join("wrong-dir"))
            .arg("--data-dir")
            .arg(&home)
            .args(["rpc", r#"{"op":"whoami"}"#])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["data"]["instance_id"], "owner");

        let missing = client(&home).arg("mcp").output().await.unwrap();
        assert!(!missing.status.success());
        assert!(missing.stdout.is_empty());
        assert!(String::from_utf8_lossy(&missing.stderr).contains("NYORU_TOKEN"));

        let rejected = check_identity(&home, &owner).await;
        assert_eq!(rejected["code"], "FORBIDDEN");
        let identity = check_identity(&home, agent).await;
        assert_eq!(identity["data"]["instance_id"], "codex");

        let output = pipe(
            client(&home).args(["rpc", "--stdin"]),
            br#"{"op":"status"}"#,
        )
        .await;
        assert!(!output.status.success());
        assert!(output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stdout).contains(&owner));
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["code"], "RESULT_UNKNOWN");
        daemon.await.unwrap();
    })
    .await
    .unwrap();
    std::fs::remove_dir_all(home).unwrap();
}
