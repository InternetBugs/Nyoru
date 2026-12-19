use super::*;
use nyoru_protocol::{Envelope, Listener, ok, receive, secret_file, send};

#[test]
fn demo_has_a_separate_home_and_explicit_flag() {
    let base = Path::new(r"C:\Nyoru 测试");
    let exe = Path::new("nyoru-worker.exe");
    let normal = Backend::new(base.to_owned(), false);
    let demo = Backend::new(base.to_owned(), true);
    assert_eq!(normal.home, base);
    assert_eq!(demo.home, base.join("demo"));
    assert!(
        normal
            .command(exe)
            .get_args()
            .eq(["--data-dir", r"C:\Nyoru 测试"])
    );
    assert!(
        demo.command(exe)
            .get_args()
            .eq(["--data-dir", r"C:\Nyoru 测试\demo", "--demo"])
    );
}

#[tokio::test]
async fn stale_worker_token_does_not_mean_ready() {
    let home = tempfile::tempdir_in(env!("OUT_DIR")).unwrap();
    let backend = Backend::new(home.path().to_owned(), false);
    secret_file(&backend.home, "worker.token", true).unwrap();
    let worker = Listener::bind(&backend.home, Service::Worker).unwrap();
    assert!(backend.probe(Service::Worker).await.unwrap());
    drop(worker);
    assert!(!backend.probe(Service::Worker).await.unwrap());
}

#[tokio::test]
async fn startup_lock_excludes_a_second_window_until_release() {
    let home = tempfile::tempdir_in(env!("OUT_DIR")).unwrap();
    let first = startup_lock(home.path()).await.unwrap();
    assert!(timeout(POLL, startup_lock(home.path())).await.is_err());
    drop(first);
    timeout(START_LIMIT, startup_lock(home.path()))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn whoami_denial_blocks_startup_without_exposing_the_reply() {
    let home = tempfile::tempdir_in(env!("OUT_DIR")).unwrap();
    let backend = Backend::new(home.path().to_owned(), false);
    let mut daemon = Listener::bind(&backend.home, Service::Daemon).unwrap();
    let token = secret_file(&backend.home, "owner.token", true).unwrap();
    let server = async {
        let mut connection = daemon.accept().await.unwrap();
        let _: Envelope = receive(&mut connection, 2048).await.unwrap();
        send(&mut connection, &json!({"ok":false,"message":token}))
            .await
            .unwrap();
    };
    let (result, ()) = tokio::join!(backend.probe(Service::Daemon), server);
    assert!(!result.unwrap_err().contains(&token));
}

#[tokio::test]
async fn ipc_keeps_credentials_native_and_never_replays_a_lost_reply() {
    let home = tempfile::tempdir_in(env!("OUT_DIR")).unwrap();
    let backend = Backend::new(home.path().to_owned(), false);
    let _worker = Listener::bind(&backend.home, Service::Worker).unwrap();
    let mut daemon = Listener::bind(&backend.home, Service::Daemon).unwrap();
    let token = secret_file(&backend.home, "owner.token", true).unwrap();

    let server = async {
        for op in ["whoami", "list", "echo", "write"] {
            let mut connection = daemon.accept().await.unwrap();
            let envelope: Envelope = receive(&mut connection, 2048).await.unwrap();
            assert!(envelope.token == token);
            assert_eq!(envelope.request, json!({"op":op}));
            let reply = match op {
                "echo" => ok(json!({"nested":[format!("identity {token}")]})),
                "write" => break, // Close the pipe after accepting the request.
                _ => ok(json!(op)),
            };
            send(&mut connection, &reply).await.unwrap();
        }
        assert!(timeout(POLL, daemon.accept()).await.is_err());
    };
    let client = async {
        let (start, list) =
            tokio::join!(backend.ensure_running(), backend.rpc(json!({"op":"list"})));
        start.unwrap();
        assert_eq!(list.unwrap(), ok(json!("list")));
        let error = backend.rpc(json!({"op":"echo"})).await.unwrap_err();
        assert!(!error.contains(&token));
        let error = backend.rpc(json!({"op":"write"})).await.unwrap_err();
        assert!(error.starts_with("RESULT_UNKNOWN"));
    };
    timeout(START_LIMIT, async { tokio::join!(server, client) })
        .await
        .unwrap();
}
