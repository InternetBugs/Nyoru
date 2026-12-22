use super::*;

// Opt in with an absolute path to the freshly built CLI. The keyring slot is
// unique to this temporary home and is cleared even on an assertion failure.
#[tokio::test]
#[ignore = "requires the system keyring and NYORU_TEST_CLI"]
async fn installed_command_reads_its_own_grant_and_removes_it() {
    use nyoru_protocol::{Envelope, Listener, Service, ok, receive, send};
    let dir = tempfile::tempdir().unwrap();
    let mut setup = fixture(dir.path(), true);
    setup.command = PathBuf::from(env::var_os("NYORU_TEST_CLI").unwrap());
    let mut listener = Listener::bind(&setup.home, Service::Daemon).unwrap();
    struct Cleanup<'a>(&'a Setup);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = credentials::remove(&self.0.home, &self.0.id);
        }
    }
    let _cleanup = Cleanup(&setup);
    let token = nyoru_protocol::new_secret();
    let expected = token.clone();
    let id = setup.id.clone();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            for name in ["whoami", "whoami", "hosts", "whoami", "tasks"] {
                let mut peer = listener.accept().await.unwrap();
                let envelope: Envelope = receive(&mut peer, 4096).await.unwrap();
                assert!(envelope.token == expected);
                assert_eq!(envelope.request, json!({"op":name}));
                let response = match name {
                    "whoami" => json!({"instance_id":id,"owner":false,"role":"observe"}),
                    "hosts" => json!([{"id":"fictional"}]),
                    _ => json!([]),
                };
                send(&mut peer, &ok(response)).await.unwrap();
            }
        }
    });
    setup.execute("preview", "").await.unwrap();
    assert!(!setup.file.as_ref().unwrap().exists());
    let report = setup.execute("install", &token).await.unwrap();
    assert_eq!(report["hosts"], 1);
    assert_eq!(report["tasks"], 0);
    assert!(!setup.read().unwrap().unwrap().contains(&token));
    assert_eq!(setup.execute("test", "").await.unwrap(), report);
    server.await.unwrap();
    setup.execute("remove", "").await.unwrap();
    assert!(credentials::load(&setup.home, &setup.id).is_err());
    assert!(!setup.read().unwrap().unwrap().contains(&setup.id));
}

fn fixture(dir: &std::path::Path, codex: bool) -> Setup {
    Setup {
        id: format!(
            "nyoru-{}-123456abcdef",
            if codex { "codex" } else { "claude" }
        ),
        codex,
        file: Some(dir.join(if codex { "config.toml" } else { ".claude.json" })),
        home: dir.join("测试 workspace"),
        command: dir.join("Nyoru Desktop").join("nyoru.exe"),
    }
}

#[test]
fn generic_mcp_uses_a_copyable_entry_without_publishing_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut setup = fixture(dir.path(), false);
    setup.id = "nyoru-mcp-123456abcdef".into();
    setup.file = None;
    let snippet = setup.edit(None, false).unwrap().unwrap();
    let doc: Value = serde_json::from_str(&snippet).unwrap();
    assert_eq!(doc["mcpServers"][&setup.id], setup.json_entry());
    setup.publish(None, &snippet).unwrap();
    assert!(setup.read().unwrap().is_none());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[test]
fn preserves_other_servers_and_rejects_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    for (codex, original) in [
        (
            true,
            "# keep me\nmodel = 'abc'\n[mcp_servers.test]\ncommand = 'existing'\n",
        ),
        (
            false,
            r#"{"projects":{"repo":true},"mcpServers":{"test":{"command":"existing"}}}"#,
        ),
    ] {
        let setup = fixture(dir.path(), codex);
        fs::create_dir_all(&setup.home).unwrap();
        let snippet = setup.edit(None, false).unwrap().unwrap();
        assert!(snippet.contains("--instance") && !snippet.contains("existing"));
        setup.publish(None, original).unwrap();
        let edited = setup.edit(Some(original), false).unwrap().unwrap();
        assert!(edited.contains("existing"));
        assert!(setup.edit(Some(&edited), false).is_err());
        assert!(
            setup
                .edit(Some(&edited.replace("nyoru.exe", "changed")), true)
                .is_err()
        );
        assert!(setup.edit(Some("[invalid"), false).is_err());
        assert!(setup.publish(None, &edited).is_err());
        assert!(setup.publish(Some("concurrent edit"), &edited).is_err());
        assert_eq!(setup.read().unwrap().unwrap(), original);
        setup.publish(Some(original), &edited).unwrap();
        let removed = setup.edit(Some(&edited), true).unwrap().unwrap();
        setup.publish(Some(&edited), &removed).unwrap();
        assert!(setup.edit(Some(&removed), true).unwrap().is_none());
        if codex {
            assert_eq!(removed, original);
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&removed).unwrap(),
                serde_json::from_str::<Value>(original).unwrap()
            );
        }
    }
}
