use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode as Status, header},
};
use nyoru_protocol::{Envelope, call, exchange, new_secret, ok, receive, secret_file, send};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use tower::ServiceExt;
use uuid::Uuid;

const HOST: &str = "127.0.0.1:8421";
const ORIGIN: &str = "http://127.0.0.1:8421";

struct Lab {
    home: PathBuf,
    owner: String,
    worker: String,
    agent: String,
    received: mpsc::UnboundedReceiver<Envelope>,
    server: JoinHandle<()>,
}

impl Lab {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("nyorud-{}", Uuid::new_v4()));
        let mut listener = Listener::bind(&home, Service::Worker).unwrap();
        let owner = secret_file(&home, "owner.token", true).unwrap();
        let worker = secret_file(&home, "worker.token", true).unwrap();
        let owner_for_monitor = owner.clone();
        let (tx, received) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            loop {
                let mut peer = listener.accept().await.unwrap();
                let envelope: Envelope = receive(&mut peer, 2 * 1024 * 1024).await.unwrap();
                let response = match envelope.request["op"].as_str().unwrap() {
                    "whoami" if envelope.web => ok(json!({
                        "instance_id":"connector", "owner":false, "local":false, "role":"operate"
                    })),
                    "whoami" => ok(json!({"local":true})),
                    "public_status_snapshot" if envelope.token == owner_for_monitor && !envelope.web => {
                        // Background configuration reads are independent of HTTP client requests.
                        let _ = send(&mut peer, &ok(json!({"enabled":false}))).await;
                        continue;
                    }
                    "tasks" => ok(json!([{"session_id":"S1"},{"session_id":"S2"}])),
                    "memory" => {
                        ok(json!({"notes":[format!("internal {}", envelope.worker_token)]}))
                    }
                    "web_login" => ok(json!({"token":new_secret()})),
                    "shutdown" if envelope.request["request_id"] == "busy" => {
                        nyoru_protocol::error("WORKSPACE_BUSY", "Live session")
                    }
                    "shutdown" if envelope.request["request_id"] == "pending" => {
                        ok(json!({"stopping":false}))
                    }
                    "shutdown" => ok(json!({"stopping":true})),
                    "input" => {
                        tx.send(envelope).unwrap();
                        continue;
                    }
                    _ => ok(envelope.request.clone()),
                };
                tx.send(envelope).unwrap();
                send(&mut peer, &response).await.unwrap();
            }
        });
        Self {
            home,
            owner,
            worker,
            agent: new_secret(),
            received,
            server,
        }
    }

    async fn relay(&mut self) -> Arc<relay::Relay> {
        let relay = relay::Relay::connect(self.home.clone()).await.unwrap();
        let check = self.received.recv().await.unwrap();
        assert!(check.token == self.owner && check.worker_token == self.worker && !check.web);
        assert_eq!(check.request, json!({"op":"whoami"}));
        Arc::new(relay)
    }

    async fn http(&mut self) -> Router {
        web::router(
            self.relay().await,
            HOST.parse().unwrap(),
            None,
            false,
            Arc::new(web::PublicStatus::default()),
        )
    }

    async fn daemon(&mut self, web: bool) -> (JoinHandle<Result<()>>, Option<String>) {
        let listener = Listener::bind(&self.home, Service::Daemon).unwrap();
        let relay = self.relay().await;
        let gateway = web::Gateway::new(None, false);
        let url = if web {
            Some(
                gateway
                    .start(relay.clone(), "127.0.0.1:0".parse().unwrap())
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        (tokio::spawn(relay::serve(listener, relay, gateway)), url)
    }

    async fn owner_call(&self, op: &str) -> Value {
        let body = json!({"op":op});
        timeout(Duration::from_secs(5), call(&self.home, &self.owner, body))
            .await
            .unwrap()
            .unwrap()
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.agent))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    async fn no_forward(&mut self) {
        assert!(
            timeout(Duration::from_millis(100), self.received.recv())
                .await
                .is_err()
        );
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

async fn request(app: &Router, req: Request<Body>, status: Status) -> Value {
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        !response
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn http_requires_explicit_loopback_and_exact_https_proxy() {
    assert!(Args::try_parse_from(["nyorud"]).unwrap().web.is_none());
    assert!(Args::try_parse_from(["nyorud", "--agent-only"]).is_err());
    assert!(Args::try_parse_from(["nyorud", "--web-ready", "ready"]).is_err());
    for bad in [
        "0.0.0.0:0",
        "[::]:0",
        "192.0.2.1:80",
        "example.invalid:8000",
    ] {
        assert!(loopback(bad).is_err());
    }
    assert!(loopback("127.0.0.1:0").is_ok());
    assert!(loopback("[::1]:0").is_ok());
    for bad in [
        "http://example.invalid",
        "https://example.invalid/path",
        "https://user@example.invalid",
        "https://*.invalid",
        "https://example.invalid:xyz",
    ] {
        assert!(web::trusted_origin(bad).is_err());
    }
    assert!(web::trusted_origin("https://example.invalid:8443").is_ok());
    assert_eq!(
        web::trusted_origin("https://example.invalid:443").unwrap(),
        "https://example.invalid"
    );
}

#[tokio::test]
async fn connector_exposes_the_same_ssh_tools_over_openapi_and_mcp() {
    let mut lab = Lab::new();
    let app = web::router(
        lab.relay().await,
        HOST.parse().unwrap(),
        Some("https://test.invalid".into()),
        true,
        Arc::new(web::PublicStatus::default()),
    );
    let mut schema = lab.request("GET", "/openapi.json", "");
    schema.headers_mut().remove(header::AUTHORIZATION);
    let reply = app.clone().oneshot(schema).await.unwrap();
    let bytes = to_bytes(reply.into_body(), 128 * 1024).await.unwrap();
    let spec: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(spec["servers"][0]["url"], "https://test.invalid");
    assert!(spec["paths"]["/v1/exec"]["post"]["requestBody"].is_object());
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mut req = lab.request("POST", "/mcp", list);
    req.headers_mut().remove(header::AUTHORIZATION);
    request(&app, req, Status::UNAUTHORIZED).await;
    assert_eq!(
        app.clone()
            .oneshot(lab.request("GET", "/", ""))
            .await
            .unwrap()
            .status(),
        Status::NOT_FOUND
    );
    lab.no_forward().await;
    let reply = app
        .clone()
        .oneshot(lab.request("POST", "/mcp", list))
        .await
        .unwrap();
    let bytes = to_bytes(reply.into_body(), 128 * 1024).await.unwrap();
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = result["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), spec["paths"].as_object().unwrap().len());
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        assert!(!matches!(name, "takeover" | "grant" | "peer_rpc" | "rpc"));
        assert!(spec["paths"][format!("/v1/{name}")].is_object());
    }
    for (path, body, status) in [
        ("/v1/rpc", r#"{"op":"peer_rpc"}"#, Status::FORBIDDEN),
        (
            "/v1/rpc",
            r#"{"op":"tasks","viewer":"tab"}"#,
            Status::BAD_REQUEST,
        ),
        ("/v1/open", r#"{"host_id":"h"}"#, Status::BAD_REQUEST),
        (
            "/v1/open",
            r#"{"host_id":"h","request_id":"1","op":"grant"}"#,
            Status::BAD_REQUEST,
        ),
    ] {
        request(&app, lab.request("POST", path, body), status).await;
    }
    let denied = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grant"}}"#;
    assert_eq!(
        request(&app, lab.request("POST", "/mcp", denied), Status::OK).await["error"]["code"],
        -32602
    );
    while let Ok(envelope) = lab.received.try_recv() {
        assert_eq!(envelope.request, json!({"op":"whoami"}));
    }
    let body = r#"{"host_id":"h","command":"pwd","request_id":"1"}"#;
    let exec = request(&app, lab.request("POST", "/v1/exec", body), Status::OK).await;
    assert_eq!(
        exec["data"],
        json!({"op":"exec","command":"pwd","host_id":"h","request_id":"1"})
    );
}

#[tokio::test]
async fn public_status_is_opt_in_and_works_on_headless_listeners() {
    let mut lab = Lab::new();
    let relay = lab.relay().await;
    for agent_only in [true, false] {
        let public = Arc::new(web::PublicStatus::default());
        let app = web::router(
            relay.clone(),
            HOST.parse().unwrap(),
            Some("https://test.invalid".into()),
            agent_only,
            public.clone(),
        );
        let get = |path: &str| {
            Request::builder()
                .uri(path)
                .header(header::HOST, "test.invalid")
                .header(header::ORIGIN, "https://test.invalid")
                .body(Body::empty())
                .unwrap()
        };
        let paths = ["/status", "/status.js", "/status.json"];
        for path in paths {
            request(&app, get(path), Status::NOT_FOUND).await;
        }
        *public.write().await = Some(json!({"enabled":true,"hosts":[]}));
        for (path, content_type) in
            paths
                .into_iter()
                .zip(["text/html", "text/javascript", "application/json"])
        {
            let reply = app.clone().oneshot(get(path)).await.unwrap();
            assert_eq!(reply.status(), Status::OK);
            assert_eq!(reply.headers()[header::CACHE_CONTROL], "no-store");
            assert!(
                reply.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with(content_type)
            );
        }
        request(&app, get("/v1/whoami"), Status::UNAUTHORIZED).await;
        let mut cross_origin = get("/status.json");
        cross_origin
            .headers_mut()
            .insert(header::ORIGIN, "https://other.invalid".parse().unwrap());
        request(&app, cross_origin, Status::FORBIDDEN).await;
    }
    for op in ["public_status_get", "public_status_set", "public_status_snapshot"] {
        let reply = relay.browser(&lab.agent, json!({"op":op})).await;
        assert_eq!(reply["code"], "FORBIDDEN");
    }
    lab.no_forward().await;
}

#[tokio::test]
async fn ipc_sets_internal_identity_and_never_resends_after_disconnect() {
    let mut lab = Lab::new();
    let (daemon, _) = lab.daemon(false).await;
    for (web, worker_token) in [(true, String::new()), (false, new_secret())] {
        let envelope = Envelope {
            token: lab.owner.clone(),
            request: json!({"op":"sessions"}),
            web,
            worker_token,
        };
        let reply = exchange(&lab.home, Service::Daemon, envelope)
            .await
            .unwrap();
        assert_eq!(reply["code"], "FORBIDDEN");
    }
    let login = json!({"op":"web_login", "request_id":"r1"});
    let denied = call(&lab.home, &lab.agent, login.clone()).await.unwrap();
    assert_eq!(denied["code"], "FORBIDDEN");
    let reply = call(&lab.home, &lab.owner, login.clone()).await.unwrap();
    assert!(reply["data"]["token"].is_string());
    let accepted = lab.received.recv().await.unwrap();
    assert!(accepted.token == lab.owner && accepted.worker_token == lab.worker && !accepted.web);
    assert_eq!(accepted.request, login);
    let input = json!({"op":"input", "request_id":"r2", "session_id":"S1", "epoch":2, "data":"ok"});
    let reply = call(&lab.home, &lab.agent, input.clone()).await.unwrap();
    assert_eq!(reply["code"], "RESULT_UNKNOWN");
    assert_eq!(lab.received.recv().await.unwrap().request, input);
    lab.no_forward().await;
    daemon.abort();
    let _ = daemon.await;
}

#[tokio::test]
async fn only_local_owner_can_control_the_gateway_and_shutdown() {
    let mut lab = Lab::new();
    let (daemon, _) = lab.daemon(false).await;
    let app = lab.http().await;
    for op in ["web_start", "web_status", "web_stop", "shutdown"] {
        let body = json!({"op":op,"request_id":"one"});
        let reply = call(&lab.home, &lab.agent, body.clone()).await.unwrap();
        assert_eq!(reply["code"], "FORBIDDEN");
        let req = lab.request("POST", "/v1/rpc", &body.to_string());
        request(&app, req, Status::FORBIDDEN).await;
    }
    let remote = json!({"op":"web_start", "address":"0.0.0.0:0"});
    let reply = call(&lab.home, &lab.owner, remote).await.unwrap();
    assert_eq!(reply["code"], "INVALID_ARGUMENT");
    assert_eq!(lab.owner_call("web_status").await, ok(json!({"url":null})));
    for op in ["web_start", "web_status", "web_stop"] {
        let desktop = json!({"op":op, "viewer":"desktop", "request_id":Uuid::new_v4().to_string()});
        let reply = call(&lab.home, &lab.owner, desktop).await.unwrap();
        if op == "web_stop" {
            assert_eq!(reply, ok(json!({"url":null})));
        } else {
            assert!(reply["data"]["url"].is_string());
        }
    }
    lab.no_forward().await;
    daemon.abort();
    let _ = daemon.await;
}

#[tokio::test]
async fn owner_can_toggle_http_without_a_worker_round_trip() {
    let mut lab = Lab::new();
    let (daemon, _) = lab.daemon(false).await;
    let off = ok(Value::Null);
    let status_off = ok(json!({"url":null}));
    assert_eq!(lab.owner_call("web_status").await, status_off);
    let (one, two) = tokio::join!(lab.owner_call("web_start"), lab.owner_call("web_start"));
    assert_eq!(one, two);
    assert_eq!(one, lab.owner_call("web_status").await);
    let url = one["data"]["url"].as_str().unwrap();
    let address = url
        .strip_prefix("http://")
        .unwrap()
        .parse::<SocketAddr>()
        .unwrap();
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(address.port(), 0);
    let mut stream = TcpStream::connect(address).await.unwrap();
    // Leave an HTTP request half-written. Stopping must also disable this socket.
    let message = format!(
        "POST /v1/rpc HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: 14\r\n\r\n{{",
        lab.agent
    );
    stream.write_all(message.as_bytes()).await.unwrap();
    assert_eq!(lab.owner_call("web_stop").await, off);
    assert_eq!(lab.owner_call("web_stop").await, off);
    assert_eq!(lab.owner_call("web_status").await, status_off);
    let mut bytes = Vec::new();
    let _ = timeout(Duration::from_secs(3), stream.read_to_end(&mut bytes))
        .await
        .unwrap();
    assert!(!bytes.starts_with(b"HTTP/1.1 200"));
    let restarted = lab.owner_call("web_start").await;
    assert!(restarted["data"]["url"].is_string());
    assert_eq!(lab.owner_call("web_stop").await, off);
    lab.no_forward().await;
    daemon.abort();
    let _ = daemon.await;
}

#[tokio::test]
async fn initial_web_listener_is_managed_and_shutdown_requires_worker_confirmation() {
    let mut lab = Lab::new();
    let (daemon, initial) = lab.daemon(true).await;
    let running = ok(json!({"url":initial}));
    let off = ok(Value::Null);
    assert_eq!(lab.owner_call("web_status").await, running);
    assert_eq!(lab.owner_call("web_start").await, running);
    assert_eq!(lab.owner_call("web_stop").await, off);
    let restarted = lab.owner_call("web_start").await;
    assert!(restarted["data"]["url"].is_string());
    for id in ["busy", "pending", "stop"] {
        let body = json!({"op":"shutdown", "request_id":id});
        let reply = call(&lab.home, &lab.owner, body.clone()).await.unwrap();
        let message = lab.received.recv().await.unwrap();
        assert!(message.token == lab.owner && !message.web && message.worker_token == lab.worker);
        assert_eq!(message.request, body);
        match id {
            "busy" => assert_eq!(reply["code"], "WORKSPACE_BUSY"),
            "pending" => assert_eq!(reply, ok(json!({"stopping":false}))),
            _ => assert_eq!(reply, ok(json!({"stopping":true}))),
        }
        if id != "stop" {
            assert_eq!(lab.owner_call("web_status").await, restarted);
        }
    }
    timeout(Duration::from_secs(5), daemon)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    lab.no_forward().await;
}

#[tokio::test]
async fn http_auth_and_request_limits_apply_before_forwarding() {
    let mut lab = Lab::new();
    let app = lab.http().await;
    let rpc = || lab.request("POST", "/v1/rpc", r#"{"op":"tasks"}"#);
    let mut missing = rpc();
    missing.headers_mut().remove(header::AUTHORIZATION);
    request(&app, missing, Status::UNAUTHORIZED).await;
    let mut duplicate = rpc();
    duplicate
        .headers_mut()
        .append(header::AUTHORIZATION, "Bearer second".parse().unwrap());
    request(&app, duplicate, Status::UNAUTHORIZED).await;
    let mut cross_origin = rpc();
    cross_origin
        .headers_mut()
        .insert(header::ORIGIN, "https://other.invalid".parse().unwrap());
    request(&app, cross_origin, Status::FORBIDDEN).await;
    let mut no_host = rpc();
    no_host.headers_mut().remove(header::HOST);
    request(&app, no_host, Status::FORBIDDEN).await;
    for token in [&lab.owner, &lab.worker] {
        let mut req = rpc();
        req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        request(&app, req, Status::FORBIDDEN).await;
    }
    for body in [r#"{"op":"web_login"}"#, r#"{"op":"grant"}"#] {
        request(
            &app,
            lab.request("POST", "/v1/rpc", body),
            Status::FORBIDDEN,
        )
        .await;
    }
    for body in [
        "null",
        "{}",
        "{",
        r#"{"op":"tasks","web":false}"#,
        r#"{"op":"tasks","worker_token":"x"}"#,
    ] {
        request(
            &app,
            lab.request("POST", "/v1/rpc", body),
            Status::BAD_REQUEST,
        )
        .await;
    }
    let oversized = " ".repeat(4 * 1024 * 1024 + 1);
    request(
        &app,
        lab.request("POST", "/v1/rpc", &oversized),
        Status::PAYLOAD_TOO_LARGE,
    )
    .await;
    lab.no_forward().await;
}

#[tokio::test]
async fn static_site_and_proxy_use_exact_host_origin_pairs() {
    let mut lab = Lab::new();
    let app = web::router(
        lab.relay().await,
        HOST.parse().unwrap(),
        Some("https://web.invalid".into()),
        false,
        Arc::new(web::PublicStatus::default()),
    );
    for (host, origin, allowed) in [
        (HOST, ORIGIN, true),
        ("web.invalid", "https://web.invalid", true),
        (HOST, "https://web.invalid", false),
        ("web.invalid", ORIGIN, false),
        (HOST, "null", false),
        ("other.invalid", "https://other.invalid", false),
    ] {
        let req = Request::builder()
            .uri("/")
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            res.status(),
            if allowed {
                Status::OK
            } else {
                Status::FORBIDDEN
            }
        );
        assert!(
            res.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .contains("script-src 'self'")
        );
    }
    for path in [
        "/../owner.token",
        "/%2e%2e/worker.token",
        "/Cargo.toml",
        "/src/main.rs",
    ] {
        request(&app, lab.request("GET", path, ""), Status::NOT_FOUND).await;
    }
    lab.no_forward().await;
}

#[tokio::test]
async fn versioned_routes_preserve_viewer_and_request_ids_and_filter_secrets() {
    let mut lab = Lab::new();
    let app = lab.http().await;
    for (method, path, body, expected) in [
        (
            "GET",
            "/v1/whoami?viewer=tab",
            "",
            json!({"op":"whoami","viewer":"tab"}),
        ),
        ("GET", "/v1/tasks", "", json!({"op":"tasks"})),
        ("GET", "/v1/tasks/S2", "", json!({"op":"tasks"})),
        (
            "POST",
            "/v1/tasks/S1/claim",
            r#"{"epoch":3,"request_id":"r1","viewer":"tab"}"#,
            json!({"op":"claim","session_id":"S1","epoch":3,"request_id":"r1","viewer":"tab"}),
        ),
        (
            "POST",
            "/v1/rpc",
            r#"{"op":"observe","session_id":"S1","after":0}"#,
            json!({"op":"observe","session_id":"S1","after":0}),
        ),
    ] {
        let mut req = lab.request(method, path, body);
        req.headers_mut().remove(header::ORIGIN);
        let reply = request(&app, req, Status::OK).await;
        assert_eq!(reply["ok"], true);
        if path == "/v1/tasks/S2" {
            assert_eq!(reply["data"], json!({"session_id":"S2"}));
        }
        let envelope = lab.received.recv().await.unwrap();
        assert!(envelope.web && envelope.token == lab.agent && envelope.worker_token == lab.worker);
        assert_eq!(envelope.request, expected);
    }
    let reply = request(
        &app,
        lab.request("POST", "/v1/rpc", r#"{"op":"memory"}"#),
        Status::OK,
    )
    .await;
    assert_eq!(reply["code"], "RESULT_UNKNOWN");
    assert!(!reply.to_string().contains(&lab.worker));
}
