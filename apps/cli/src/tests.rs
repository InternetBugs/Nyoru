use super::*;

fn parse(args: &[&str], input: &[u8]) -> Result<Value> {
    let args = cli().try_get_matches_from(
        ["nyoru", "--data-dir", "mock"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let (name, sub) = args.subcommand().unwrap();
    request(name, sub, input)
}

#[test]
fn credentials_fail_closed() {
    use env::VarError::NotPresent;
    let forbidden = || panic!("tried to read owner credentials");
    assert!(credential(Err(NotPresent), true, forbidden).is_err());
    for mcp in [false, true] {
        assert!(credential(Ok("  ".into()), mcp, forbidden).is_err());
        assert!(
            credential(
                Err(env::VarError::NotUnicode("invalid".into())),
                mcp,
                forbidden
            )
            .is_err()
        );
        assert_eq!(
            credential(Ok("mock-agent".into()), mcp, forbidden).unwrap(),
            "mock-agent"
        );
    }
    assert_eq!(
        credential(Err(NotPresent), false, || Ok("mock-owner".into())).unwrap(),
        "mock-owner"
    );
}

#[test]
fn cli_preserves_data_and_request_ids() {
    cli().debug_assert();
    let args = [
        "input",
        "S1",
        "--epoch",
        "2",
        "你好\r",
        "--request-id",
        "r1",
    ];
    let input = parse(&args, &[]).unwrap();
    assert_eq!(
        input,
        json!({"op":"input", "session_id":"S1", "epoch":2, "data":"你好\r", "request_id":"r1"})
    );
    assert_eq!(parse(&args, &[]).unwrap(), input);
    let open = || parse(&["open", "H1"], &[]).unwrap();
    let id = open()["request_id"].as_str().unwrap().to_owned();
    assert!(Uuid::parse_str(&id).is_ok());
    assert_ne!(id, open()["request_id"]);
    assert_eq!(
        parse(&["observe", "S1"], &[]).unwrap(),
        json!({"op":"observe", "session_id":"S1"})
    );
    assert_eq!(
        parse(&["observe", "S1", "--after", "0"], &[]).unwrap()["after"],
        0
    );
    assert_eq!(
        parse(&["heartbeat", "S1", "--epoch", "3"], &[]).unwrap(),
        json!({"op":"heartbeat", "session_id":"S1", "epoch":3})
    );
    assert!(parse(&["accept", "S1", "--epoch", "2"], &[]).is_err());
    assert!(parse(&["close", "S1", "--epoch", "na"], &[]).is_err());
    assert!(
        parse(
            &["resize", "S1", "--epoch", "3", "--cols", "0", "--rows", "5"],
            &[]
        )
        .is_err()
    );
}

#[test]
fn named_commands_map_to_wire_fields() {
    for name in ["whoami", "status", "hosts", "tasks", "sessions"] {
        assert_eq!(parse(&[name], &[]).unwrap(), json!({"op":name}));
    }
    let cases = [
        ("operation r1", json!({"op":"operation","id":"r1"})),
        ("prepare Blog", json!({"op":"prepare","query":"Blog"})),
        ("memory H1", json!({"op":"memory","host_id":"H1"})),
        ("open H1", json!({"op":"open","host_id":"H1"})),
        (
            "exec H1 pwd",
            json!({"op":"exec","host_id":"H1","command":"pwd"}),
        ),
        (
            "remember H1 reviewed",
            json!({"op":"remember","host_id":"H1","text":"reviewed"}),
        ),
        (
            "remember H1 reviewed --session-id S1",
            json!({"op":"remember","host_id":"H1","text":"reviewed","session_id":"S1"}),
        ),
        (
            "takeover S1 --epoch 1",
            json!({"op":"takeover","session_id":"S1","epoch":1}),
        ),
        (
            "handoff S1 --epoch 2 --to codex --note ready",
            json!({"op":"handoff","session_id":"S1","epoch":2,"to":"codex","note":"ready"}),
        ),
        (
            "claim S1 --epoch 3",
            json!({"op":"claim","session_id":"S1","epoch":3}),
        ),
        (
            "accept S1 --epoch 3 --seq 42",
            json!({"op":"accept","session_id":"S1","epoch":3,"seq":42}),
        ),
        (
            "resize S1 --epoch 4 --cols 120 --rows 40",
            json!({"op":"resize","session_id":"S1","epoch":4,"cols":120,"rows":40}),
        ),
        (
            "close S1 --epoch 4",
            json!({"op":"close","session_id":"S1","epoch":4}),
        ),
    ];
    for (command, mut expected) in cases {
        let mut args: Vec<_> = command.split_whitespace().collect();
        if !matches!(args[0], "prepare" | "memory" | "operation") {
            args.extend(["--request-id", "example-id"]);
            expected["request_id"] = json!("example-id");
        }
        assert_eq!(parse(&args, &[]).unwrap(), expected);
    }
}

#[tokio::test]
async fn mcp_requires_a_verified_agent_before_forwarding() {
    for data in [
        json!({"instance_id":"owner"}),
        json!({"id":"owner"}),
        json!({"id":"mock", "role":"owner"}),
        json!({}),
    ] {
        let reply = mcp::agent_call(
            async |body: Value| {
                assert_eq!(body, json!({"op":"whoami"}));
                Ok(json!({"ok":true, "data":data}))
            },
            json!({"op":"tasks"}),
        )
        .await
        .unwrap();
        assert_eq!(reply["code"], "FORBIDDEN");
    }
    let revoked = mcp::agent_call(
        async |body: Value| {
            assert_eq!(body, json!({"op":"whoami"}));
            Ok(json!({"ok":false, "code":"REVOKED", "message":"Disabled"}))
        },
        json!({"op":"tasks"}),
    )
    .await
    .unwrap();
    assert_eq!(revoked["code"], "REVOKED");
    let reply = mcp::agent_call(
        async |body: Value| match body["op"].as_str() {
            Some("whoami") => Ok(json!({"ok":true, "data":{"instance_id":"codex"}})),
            Some("tasks") => Ok(json!({"ok":true, "data":["T1"]})),
            _ => panic!("unexpected call"),
        },
        json!({"op":"tasks"}),
    )
    .await
    .unwrap();
    assert_eq!(reply["data"], json!(["T1"]));
}

#[test]
fn rpc_accepts_one_object_and_preserves_extension_fields() {
    let payload = json!({"op":"example", "extra":[1,2],"request_id":"r1"});
    let raw = payload.to_string();
    assert_eq!(parse(&["rpc", &raw], &[]).unwrap(), payload);
    assert_eq!(parse(&["rpc", "--stdin"], raw.as_bytes()).unwrap(), payload);
    assert!(parse(&["rpc", &raw, "--stdin"], &[]).is_err());
    assert!(parse(&["rpc"], &[]).is_err());
    for bad in [
        "null",
        "[]",
        "{}",
        "{",
        r#"{"op":null}"#,
        r#"{"op":"open","request_id":""}"#,
        r#"{"op":"whoami"}{}"#,
    ] {
        assert!(parse(&["rpc", bad], &[]).is_err());
    }
    let open = parse(&["rpc", "--stdin"], br#"{"op":"open","host_id":"H1"}"#).unwrap();
    assert!(open["request_id"].is_string());
}

const START: &str = concat!(
    r#"{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mock","version":"1"}}}"#,
    "\n",
    r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    "\n"
);

async fn exchange(input: &str, call: impl AsyncFnMut(Value) -> Result<Value>) -> Vec<Value> {
    let mut output = Vec::new();
    mcp::serve(input.as_bytes(), &mut output, call)
        .await
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn mcp_lists_only_agent_tools_with_strict_schemas() {
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let replies = exchange(&format!("{list}\n{START}{list}\n"), async |_| {
        panic!("unexpected call")
    })
    .await;
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["error"]["code"], -32002);
    assert_eq!(replies[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["id"], "init");
    let tools = replies[2]["result"]["tools"].as_array().unwrap();
    let expected = [
        "whoami",
        "status",
        "operation",
        "hosts",
        "tasks",
        "sessions",
        "prepare",
        "open",
        "branch",
        "exec",
        "observe",
        "tail",
        "search",
        "wait",
        "input",
        "resize",
        "handoff",
        "claim",
        "accept",
        "heartbeat",
        "close",
        "memory",
        "remember",
        "file_list",
        "file_read",
        "file_write",
        "file_transfer_start",
        "file_transfer_chunk",
        "file_transfer_status",
        "file_transfer_finish",
        "file_transfer_cancel",
        "set_host_tags",
        "set_host_group",
    ];
    assert_eq!(tools.len(), expected.len());
    let contract = operations::agent_schema();
    let requests = contract["oneOf"].as_array().unwrap();
    assert_eq!(requests.len(), tools.len());
    for name in expected {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let schema = &tool["inputSchema"];
        let mut request = requests
            .iter()
            .find(|r| r["properties"]["op"]["const"] == name)
            .unwrap()
            .clone();
        request.as_object_mut().unwrap().remove("description");
        request["properties"].as_object_mut().unwrap().remove("op");
        assert_eq!(request["required"].as_array_mut().unwrap().remove(0), "op");
        assert_eq!(&request, schema);
        assert_eq!(schema["additionalProperties"], false);
        if name == "remember" {
            assert_eq!(schema["properties"]["session_id"]["type"], "string");
            assert!(
                !schema["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("session_id"))
            );
        }
        for field in [
            "op", "token", "address", "data_dir", "port", "host", "username",
        ] {
            assert!(schema["properties"].get(field).is_none());
        }
        if [
            "exec",
            "input",
            "open",
            "close",
            "accept",
            "resize",
            "handoff",
            "claim",
            "remember",
            "set_host_tags",
            "set_host_group",
        ]
        .contains(&name)
        {
            assert_eq!(tool["annotations"]["readOnlyHint"], false);
            assert!(
                schema["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("request_id"))
            );
        }
    }
}

#[tokio::test]
async fn mcp_rejects_forbidden_or_malformed_calls_before_ipc() {
    let mut input = START.to_owned();
    let cases = [
        ("rpc", json!({"op":"hosts"})),
        ("web_start", json!({})),
        ("web_stop", json!({})),
        ("web_status", json!({})),
        ("shutdown", json!({})),
        (
            "remember",
            json!({"host_id":"H1", "text":"x", "session_id":"", "request_id":"r1"}),
        ),
        (
            "takeover",
            json!({"session_id":"S1","epoch":1,"request_id":"r1"}),
        ),
        ("hosts", json!({"token":"bad"})),
        ("tasks", json!({"op":"takeover"})),
        ("whoami", json!({"data_dir":"alt"})),
        (
            "open",
            json!({"host_id":"H1","request_id":"r1","address":"fake"}),
        ),
        ("observe", json!({"session_id":"S1","after":-1})),
        ("observe", json!({"session_id":{"op":"open"}})),
        ("claim", json!({"session_id":"S1","epoch":1})),
        (
            "claim",
            json!({"session_id":"S1","epoch":"1","request_id":"r1"}),
        ),
        (
            "accept",
            json!({"session_id":"S1","epoch":1,"request_id":"r1"}),
        ),
        ("sessions", json!([])),
    ];
    for (name, arguments) in &cases {
        let call = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        input.push_str(&format!("{call}\n"));
    }
    input.push_str(r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"open","arguments":{"host_id":"H1","request_id":"r1"}}}"#);
    let replies = exchange(&input, async |_| panic!("unexpected call")).await;
    assert_eq!(replies.len(), cases.len() + 1);
    assert!(
        replies[1..]
            .iter()
            .all(|reply| reply["error"]["code"] == -32602)
    );
}

#[tokio::test]
async fn mcp_forwards_each_request_once_and_keeps_daemon_errors() {
    let mut input = START.to_owned();
    let requests = [
        json!({"op":"claim", "session_id":"S1", "epoch":3, "request_id":"r1"}),
        json!({"op":"observe", "session_id":"S1"}),
        json!({"op":"accept", "session_id":"S1", "epoch":3, "seq":7, "request_id":"r2"}),
        json!({"op":"input", "session_id":"S1", "epoch":4, "data":"answer\r", "request_id":"r3"}),
        json!({"op":"remember", "host_id":"H1", "text":"verified", "session_id":"S1", "request_id":"r4"}),
        json!({"op":"remember", "host_id":"H1", "text":"unlinked", "request_id":"r5"}),
    ];
    for (id, mut args) in requests.iter().cloned().enumerate() {
        let name = args.as_object_mut().unwrap().remove("op").unwrap();
        let call = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
        input.push_str(&format!("{call}\n"));
    }
    let mut calls = Vec::new();
    let replies = exchange(&input, async |body: Value| {
        calls.push(body.clone());
        match body["op"].as_str().unwrap() {
            "input" => bail!("fake-sensitive-transport-details"),
            "accept" => Ok(json!({"ok":false,"code":"STALE_CONTROL","message":"State changed"})),
            _ => Ok(json!({"ok":true,"data":{"seq":7,"screen":"untrusted\ntext"}})),
        }
    })
    .await;
    assert_eq!(calls, requests);
    assert_eq!(replies.len(), requests.len() + 1);
    assert_eq!(replies[2]["result"]["isError"], false);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert!(replies[3].to_string().contains("STALE_CONTROL"));
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(replies[4].to_string().contains("RESULT_UNKNOWN"));
    assert!(!replies[4].to_string().contains("fake-sensitive"));
}

#[tokio::test]
async fn mcp_resynchronizes_after_invalid_lines() {
    let input = format!(
        "{{bad\n{}\n[]\n{{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"ping\"}}\r\n",
        "x".repeat(MAX_INPUT + 10)
    );
    let replies = exchange(&input, async |_| panic!("unexpected call")).await;
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["error"]["code"], -32600);
    assert_eq!(replies[2]["error"]["code"], -32600);
    assert_eq!(replies[3], json!({"jsonrpc":"2.0","id":0,"result":{}}));
}
