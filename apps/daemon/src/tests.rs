use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode as Status, header},
};
use nyoru_protocol::{Envelope, call, exchange, new_secret, ok, receive, secret_file, send};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};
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
        let (tx, received) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            loop {
                let mut peer = listener.accept().await.unwrap();
                let envelope: Envelope = receive(&mut peer, 2 * 1024 * 1024).await.unwrap();
                let response = match envelope.request["op"].as_str().unwrap() {
                    "whoami" => ok(json!({"demo":true, "local":!envelope.web})),
                    "tasks" => ok(json!([{"session_id":"S1"},{"session_id":"S2"}])),
                    "memory" => {
                        ok(json!({"notes":[format!("internal {}", envelope.worker_token)]}))
                    }
                    "web_login" => ok(json!({"token":new_secret()})),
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
        let relay = relay::Relay::connect(self.home.clone(), true)
            .await
            .unwrap();
        let check = self.received.recv().await.unwrap();
        assert!(check.token == self.owner && check.worker_token == self.worker && !check.web);
        assert_eq!(check.request, json!({"op":"whoami"}));
        Arc::new(relay)
    }

    async fn http(&mut self) -> Router {
        web::router(self.relay().await, HOST.parse().unwrap(), None)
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
async fn wrong_worker_mode_stops_startup() {
    let lab = Lab::new();
    assert!(
        relay::Relay::connect(lab.home.clone(), false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ipc_sets_internal_identity_and_never_resends_after_disconnect() {
    let mut lab = Lab::new();
    let listener = Listener::bind(&lab.home, Service::Daemon).unwrap();
    let daemon = tokio::spawn(relay::serve(listener, lab.relay().await));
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
    let oversized = " ".repeat(1024 * 1024 + 1);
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
