//! Loopback HTTP gateway. No cookies, cross-origin API or runtime file root.
mod agent;
mod status;

pub(crate) use status::PublicStatus;

use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, Request, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header, uri::Authority},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use nyoru_protocol::{error, ok};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Mutex, watch},
    task::JoinHandle,
    time::timeout,
};

use crate::relay::Relay;

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// One switch for both the startup listener and the desktop's runtime controls.
pub struct Gateway {
    proxy: Option<String>,
    agent_only: bool,
    running: Mutex<Option<Running>>,
}

struct Running {
    public: Arc<PublicStatus>,
    monitor: JoinHandle<()>,
    url: String,
    stop: watch::Sender<()>,
    server: JoinHandle<io::Result<()>>,
}

impl Gateway {
    pub fn new(proxy: Option<String>, agent_only: bool) -> Self {
        Self {
            proxy,
            agent_only,
            running: Mutex::new(None),
        }
    }

    pub async fn start(&self, relay: Arc<Relay>, address: SocketAddr) -> io::Result<String> {
        let mut running = self.running.lock().await;
        if let Some(current) = running.as_ref().filter(|x| !x.server.is_finished()) {
            return Ok(current.url.clone());
        }
        if let Some(previous) = running.take() {
            previous.monitor.abort();
        }
        let public = Arc::new(PublicStatus::default());
        let socket = TcpListener::bind(address).await?;
        let local = socket.local_addr()?;
        let url = format!("http://{local}");
        let (stop, mut shutdown) = watch::channel(());
        let gate = shutdown.clone();
        // The per-request gate also closes old keep-alive connections with a
        // partial body. A fresh listener always gets a separate stop signal.
        let app = router(
            relay.clone(),
            local,
            self.proxy.clone(),
            self.agent_only,
            public.clone(),
        )
        .layer(middleware::from_fn(move |req: Request, next: Next| {
            let mut gate = gate.clone();
            async move {
                tokio::select! {
                    biased;
                    _ = gate.changed() => fail(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "RESULT_UNKNOWN",
                        "HTTP access stopped. Check state before continuing. Do not retry writes.",
                    ),
                    response = next.run(req) => response,
                }
            }
        }));
        let server = tokio::spawn(async move {
            axum::serve(socket, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown.changed().await;
                })
                .await
        });
        *running = Some(Running {
            monitor: tokio::spawn(status::monitor(relay, public.clone())),
            public,
            url: url.clone(),
            stop,
            server,
        });
        Ok(url)
    }

    pub async fn status(&self) -> Option<String> {
        self.running
            .lock()
            .await
            .as_ref()
            .filter(|x| !x.server.is_finished())
            .map(|x| x.url.clone())
    }

    // A revoked selection must be gone before the owner receives the write receipt.
    pub async fn reload_status(&self, relay: Arc<Relay>) {
        let mut running = self.running.lock().await;
        if let Some(current) = running.as_mut() {
            current.monitor.abort();
            let _ = (&mut current.monitor).await;
            *current.public.write().await = None;
            current.monitor = tokio::spawn(status::monitor(relay, current.public.clone()));
        }
    }

    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        if let Some(Running {
            stop,
            mut server,
            monitor,
            ..
        }) = running.take()
        {
            monitor.abort();
            drop(stop);
            // A slow reader must not block the owner's ability to turn off HTTP.
            if timeout(Duration::from_secs(2), &mut server).await.is_err() {
                server.abort();
                let _ = server.await;
            }
        }
    }
}

const MAX_BODY: usize = 4 * 1024 * 1024;
const CSP: &str = concat!(
    "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; ",
    "font-src 'self' data:; img-src 'self' data:; connect-src 'self'; ",
    "worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
);

pub fn trusted_origin(value: &str) -> Result<String, &'static str> {
    const INVALID: &str = "Provide one exact HTTPS origin without a path, user info or wildcard";
    let raw = value.strip_prefix("https://").ok_or(INVALID)?;
    let authority = raw.parse::<Authority>().map_err(|_| INVALID)?;
    if raw.contains(['@', '*', '%'])
        || authority.host().is_empty()
        || (raw != authority.host() && !authority.port_u16().is_some_and(|p| p > 0))
    {
        return Err(INVALID);
    }
    // Browsers omit the scheme's default port from Origin and Host.
    Ok(value
        .strip_suffix(":443")
        .unwrap_or(value)
        .to_ascii_lowercase())
}

#[derive(Clone)]
struct Origins {
    local: String,
    proxy: Option<String>,
}

fn one(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

impl Origins {
    fn allows(&self, headers: &HeaderMap) -> bool {
        let Some(host) = one(headers, header::HOST) else {
            return false;
        };
        let origin = one(headers, header::ORIGIN);
        if origin.is_none() && headers.contains_key(header::ORIGIN) {
            return false;
        }
        // A non-browser client may omit Origin. Never infer it from forwarded headers.
        std::iter::once(&self.local)
            .chain(&self.proxy)
            .any(|allowed| {
                let (_, authority) = allowed.split_once("://").unwrap();
                host.eq_ignore_ascii_case(authority)
                    && origin.is_none_or(|o| o.eq_ignore_ascii_case(allowed))
            })
    }
}

#[derive(Clone)]
struct Bearer(String);

fn bearer(headers: &HeaderMap) -> Option<Bearer> {
    let (scheme, token) = one(headers, header::AUTHORIZATION)?.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer")
        && (1..=512).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_graphic()))
    .then(|| Bearer(token.into()))
}

async fn guard(State(origins): State<Origins>, mut req: Request, next: Next) -> Response {
    let mut response = if req.uri().authority().is_some() || !origins.allows(req.headers()) {
        fail(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Untrusted host or origin",
        )
    } else if req.uri().path().starts_with("/v1/") || req.uri().path() == "/mcp" {
        if let Some(token) = bearer(req.headers()) {
            req.extensions_mut().insert(token);
            next.run(req).await
        } else {
            fail(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "A Bearer token is required",
            )
        }
    } else {
        next.run(req).await
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

pub fn router(
    relay: Arc<Relay>,
    address: SocketAddr,
    proxy: Option<String>,
    agent_only: bool,
    public: Arc<PublicStatus>,
) -> Router {
    let origins = Origins {
        local: match address.port() {
            80 if address.is_ipv6() => format!("http://[{}]", address.ip()),
            80 => format!("http://{}", address.ip()),
            _ => format!("http://{address}"),
        },
        proxy,
    };
    let routes = if agent_only {
        agent::router(
            relay.clone(),
            origins.proxy.as_ref().unwrap_or(&origins.local),
        )
    } else {
        Router::new()
            .route("/v1/rpc", post(rpc))
            .route("/v1/whoami", get(read))
            .route("/v1/tasks", get(read))
            .route("/v1/tasks/{id}", get(task))
            .route("/v1/tasks/{id}/claim", post(claim))
            .fallback(get(static_file))
    };
    routes
        .route("/status", get(status::read))
        .route("/status.js", get(status::read))
        .route("/status.json", get(status::read))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(origins, guard))
        .layer(Extension(public))
        .with_state(relay)
}

fn fail(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(error(code, message))).into_response()
}

fn response(reply: Value) -> Response {
    let status = match reply["code"].as_str() {
        Some("FORBIDDEN") => StatusCode::FORBIDDEN,
        Some("UNAUTHORIZED") => StatusCode::UNAUTHORIZED,
        Some("NOT_FOUND") => StatusCode::NOT_FOUND,
        Some("INVALID_ARGUMENT") => StatusCode::BAD_REQUEST,
        _ => StatusCode::OK,
    };
    (status, Json(reply)).into_response()
}

fn invalid_body(rejection: JsonRejection) -> Response {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        fail(
            rejection.status(),
            "TOO_LARGE",
            "Request body exceeds 4 MiB",
        )
    } else {
        fail(
            rejection.status(),
            "INVALID_ARGUMENT",
            "Expected a JSON request",
        )
    }
}

async fn rpc(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    Extension(public): Extension<Arc<PublicStatus>>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    match body {
        Ok(Json(request)) => {
            let toggle = request["op"] == "monitor_set";
            let reply = relay.browser(&token.0, request).await;
            if toggle && (reply["ok"] == true || reply["code"] == "RESULT_UNKNOWN") {
                status::refresh(&relay, &public).await;
            }
            response(reply)
        },
        Err(e) => invalid_body(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Viewer {
    viewer: Option<String>,
}

type ViewerQuery = Result<Query<Viewer>, QueryRejection>;

async fn query(relay: &Relay, token: &Bearer, op: &str, viewer: ViewerQuery) -> Value {
    let Ok(Query(viewer)) = viewer else {
        return error("INVALID_ARGUMENT", "Invalid viewer query");
    };
    let mut req = json!({"op":op});
    if let Some(id) = viewer.viewer {
        req["viewer"] = json!(id);
    }
    relay.browser(&token.0, req).await
}

async fn read(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    uri: Uri,
    viewer: ViewerQuery,
) -> Response {
    let op = if uri.path() == "/v1/whoami" {
        "whoami"
    } else {
        "tasks"
    };
    response(query(&relay, &token, op, viewer).await)
}

async fn task(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    Path(id): Path<String>,
    viewer: ViewerQuery,
) -> Response {
    let reply = query(&relay, &token, "tasks", viewer).await;
    if reply["ok"] != true {
        return response(reply);
    }
    let item = reply["data"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|t| t["session_id"] == id));
    match item {
        Some(item) => response(ok(item.clone())),
        None => fail(StatusCode::NOT_FOUND, "NOT_FOUND", "Task unavailable"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    epoch: u64,
    request_id: String,
    viewer: Option<String>,
}

async fn claim(
    State(relay): State<Arc<Relay>>,
    Extension(token): Extension<Bearer>,
    Path(id): Path<String>,
    body: Result<Json<Claim>, JsonRejection>,
) -> Response {
    let claim = match body {
        Ok(Json(claim)) => claim,
        Err(e) => return invalid_body(e),
    };
    let mut req =
        json!({"op":"claim", "session_id":id, "epoch":claim.epoch, "request_id":claim.request_id});
    if let Some(viewer) = claim.viewer {
        req["viewer"] = json!(viewer);
    }
    response(relay.browser(&token.0, req).await)
}

async fn static_file(uri: Uri) -> Response {
    let name = match uri.path() {
        "/" => "index.html",
        path => path.strip_prefix('/').unwrap_or_default(),
    };
    let Some(bytes) = asset(name) else {
        return fail(StatusCode::NOT_FOUND, "NOT_FOUND", "Resource not found");
    };
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    ([(header::CONTENT_TYPE, mime.to_string())], bytes).into_response()
}
