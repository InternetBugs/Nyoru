//! Explicit, local-owner-only pairing. Network tasks hold weak workspace references.
use crate::{
    Actor, Credentials, Host, as_id,
    engine::{self, Shared, Workspace},
    invalid, text_field,
};
use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nyoru_mesh::{Error as MeshError, Listener, Node, Scope, Update};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

type WeakState = Weak<Mutex<Workspace>>;

#[derive(Default)]
pub struct Peers {
    link: Option<Link>,
}

struct Link {
    workspace: String,
    sync: Arc<Node>,
    rpc: Arc<Node>,
    host_id: Option<String>,
    credential: bool,
    sync_addr: Option<SocketAddr>,
    rpc_addr: Option<SocketAddr>,
    last_sync: Value,
    imported_key: bool,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.sync.revoke();
        self.rpc.revoke();
    }
}

impl Peers {
    pub fn new() -> Self {
        Self::default()
    }

    fn paired(&self) -> Result<&Link> {
        self.link
            .as_ref()
            .filter(|l| l.host_id.is_some())
            .ok_or_else(|| anyhow!("PEER_UNPAIRED"))
    }

    fn info(&self) -> Value {
        let Some(l) = &self.link else {
            return json!({"initialized":false,"paired":false});
        };
        json!({
            "initialized":true, "paired":l.host_id.is_some(),
            "invite":{"workspace":l.workspace,"sync":STANDARD.encode(l.sync.anchor()),
                      "rpc":STANDARD.encode(l.rpc.anchor())},
            "host_id":l.host_id,"credential":l.credential,
            "sync_addr":l.sync_addr,"rpc_addr":l.rpc_addr,"last_sync":l.last_sync,
        })
    }

    fn pair(&mut self, req: &Value) -> Result<Value> {
        let link = self.link.as_mut().ok_or_else(|| anyhow!("PEER_UNPAIRED"))?;
        ensure!(link.host_id.is_none(), "PEER_ALREADY_PAIRED");
        let invite = &req["invite"];
        ensure!(as_id(&invite["workspace"])? == link.workspace, "FORBIDDEN");
        let certificate = |key| {
            STANDARD
                .decode(text_field(invite, key, 5500)?)
                .map_err(|_| invalid())
        };
        let sync = certificate("sync")?;
        let rpc = certificate("rpc")?;
        ensure!(
            sync != rpc && sync != link.rpc.anchor() && rpc != link.sync.anchor(),
            "INVALID_ARGUMENT"
        );
        let id = as_id(&req["host_id"])?;
        ensure!(id != crate::session::DEMO_HOST, "FORBIDDEN");
        let credential = wants_key(req)?;
        let mut scope = Scope::host(id);
        if credential {
            scope = scope.with_credential(id);
        }
        // A partial pairing must never leave an operable channel.
        if let Err(error) = link
            .sync
            .pair(&sync, [scope])
            .and_then(|_| link.rpc.pair_rpc(&rpc))
        {
            self.link = None;
            return Err(mesh_error(error));
        }
        link.host_id = Some(id.to_owned());
        link.credential = credential;
        Ok(self.info())
    }
}

fn wants_key(req: &Value) -> Result<bool> {
    req.get("credential")
        .map_or(Ok(false), |v| v.as_bool().ok_or_else(invalid))
}

fn address(req: &Value, field: &str) -> Result<SocketAddr> {
    let addr: SocketAddr = text_field(req, field, 80)?.parse().map_err(|_| invalid())?;
    ensure!(field == "bind" || addr.port() != 0, "INVALID_ARGUMENT");
    Ok(addr)
}

fn mesh_error(error: MeshError) -> anyhow::Error {
    anyhow!(match error {
        MeshError::Unknown => "RESULT_UNKNOWN",
        MeshError::Address | MeshError::Invalid | MeshError::Identity => "INVALID_ARGUMENT",
        MeshError::Denied | MeshError::Authentication | MeshError::Revoked => "FORBIDDEN",
        MeshError::Replay => "PEER_REPLAY",
        MeshError::Timeout => "PEER_TIMEOUT",
        MeshError::Unpaired => "PEER_UNPAIRED",
        MeshError::AlreadyPaired => "PEER_ALREADY_PAIRED",
        MeshError::Protocol | MeshError::Transport => "PEER_FAILED",
    })
}

pub async fn handle(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    clock: Instant,
) -> Result<Value> {
    ensure!(actor.local && actor.owner, "FORBIDDEN");
    match op {
        "peer_info" => Ok(state.lock().await.peers.info()),
        "peer_init" => {
            let workspace = as_id(&req["workspace"])?;
            let sync = Arc::new(Node::new(workspace).map_err(mesh_error)?);
            let rpc = Arc::new(Node::new(workspace).map_err(mesh_error)?);
            let mut w = state.lock().await;
            ensure!(w.peers.link.is_none(), "PEER_ALREADY_PAIRED");
            w.peers.link = Some(Link {
                workspace: workspace.to_owned(),
                sync,
                rpc,
                host_id: None,
                credential: false,
                sync_addr: None,
                rpc_addr: None,
                last_sync: Value::Null,
                imported_key: false,
            });
            Ok(w.peers.info())
        }
        "peer_pair" => state.lock().await.peers.pair(req),
        "peer_revoke" => {
            let mut w = state.lock().await;
            if let Some(link) = w.peers.link.take() {
                if link.imported_key
                    && let Some(id) = &link.host_id
                {
                    w.catalog.keys.remove(id);
                }
                drop(link);
            }
            Ok(json!({"revoked":true}))
        }
        "peer_send" => send(state, req).await,
        "peer_listen" => listen(state, req, clock).await,
        "peer_rpc" => {
            let addr = address(req, "addr")?;
            let node = state.lock().await.peers.paired()?.rpc.clone();
            ensure!(req["request"].is_object(), "INVALID_ARGUMENT");
            let request = Zeroizing::new(serde_json::to_vec(&req["request"])?);
            let reply = Zeroizing::new(node.rpc(addr, &request).await.map_err(mesh_error)?);
            serde_json::from_slice(&reply).map_err(|_| anyhow!("RESULT_UNKNOWN"))
        }
        _ => bail!("UNKNOWN_OPERATION"),
    }
}

async fn send(state: &Shared, req: &Value) -> Result<Value> {
    let id = as_id(&req["host_id"])?;
    let addr = address(req, "addr")?;
    let version = req["version"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(invalid)?;
    let credential = wants_key(req)?;
    let (node, update) = {
        let w = state.lock().await;
        let link = w.peers.paired()?;
        ensure!(
            link.host_id.as_deref() == Some(id) && (!credential || link.credential),
            "FORBIDDEN"
        );
        let mut host = w.catalog.store.host(id)?;
        host.protected = false; // Sealed vault entries are local to this device.
        let mut update = Update::host(id, version, serde_json::to_vec(&host)?);
        if credential {
            let key = w
                .catalog
                .keys
                .get(id)
                .ok_or_else(|| anyhow!("CREDENTIAL_REQUIRED"))?;
            update = update.with_credential(id, serde_json::to_vec(key)?);
        }
        (link.sync.clone(), update)
    };
    node.send(addr, &update).await.map_err(mesh_error)?;
    Ok(json!({"host_id":id,"version":version,"credential":credential}))
}

async fn listen(state: &Shared, req: &Value, clock: Instant) -> Result<Value> {
    let kind = text_field(req, "kind", 4)?;
    let token = match kind {
        "rpc" => Some(Zeroizing::new(
            text_field(req, "agent_token", 64)?.to_owned(),
        )),
        "sync" if req.get("agent_token").is_none() => None,
        _ => return Err(invalid()),
    };
    let node = {
        let w = state.lock().await;
        let link = w.peers.paired()?;
        if let Some(token) = &token {
            check_agent(&w, token)?;
            link.rpc.clone()
        } else {
            link.sync.clone()
        }
    };
    let listener = Listener::bind(address(req, "bind")?)
        .await
        .map_err(mesh_error)?;
    let addr = listener.local_addr().map_err(mesh_error)?;
    let weak = Arc::downgrade(state);
    let mut w = state.lock().await;
    let link = w
        .peers
        .link
        .as_mut()
        .ok_or_else(|| anyhow!("PEER_UNPAIRED"))?;
    if let Some(token) = token {
        ensure!(Arc::ptr_eq(&link.rpc, &node), "PEER_UNPAIRED");
        ensure!(link.rpc_addr.is_none(), "PEER_LISTENING");
        link.rpc_addr = Some(addr);
        spawn_rpc(weak, node, listener, token, clock);
    } else {
        ensure!(Arc::ptr_eq(&link.sync, &node), "PEER_UNPAIRED");
        ensure!(link.sync_addr.is_none(), "PEER_LISTENING");
        link.sync_addr = Some(addr);
        link.last_sync = Value::Null;
        tokio::spawn(receive(weak, node, listener));
    }
    Ok(json!({"kind":kind,"addr":addr}))
}

// Accept one explicitly requested snapshot. A stale task cannot import into a
// replacement pairing, even if it was already waiting on the workspace lock.
async fn receive(weak: WeakState, node: Arc<Node>, listener: Listener) {
    let receive = node.receive_with(&listener, |update| async {
        let state = weak.upgrade().ok_or(MeshError::Revoked)?;
        let mut w = state.lock().await;
        let link = w.peers.paired().map_err(|_| MeshError::Revoked)?;
        if !Arc::ptr_eq(&link.sync, &node) {
            return Err(MeshError::Revoked);
        }
        let result = import(&mut w, update);
        let link = w.peers.link.as_mut().unwrap();
        link.last_sync = match result {
            Ok(data) => {
                link.imported_key |= data["credential"] == true;
                nyoru_protocol::ok(data)
            }
            Err(err) => crate::safe_error(err),
        };
        if link.last_sync["ok"] == true {
            Ok(())
        } else {
            Err(MeshError::Denied)
        }
    });
    let result = tokio::time::timeout(Duration::from_secs(120), receive)
        .await
        .unwrap_or(Err(MeshError::Timeout));
    let Some(state) = weak.upgrade() else { return };
    let mut w = state.lock().await;
    if let Some(link) = w
        .peers
        .link
        .as_mut()
        .filter(|l| Arc::ptr_eq(&l.sync, &node))
    {
        link.sync_addr = None;
        if link.last_sync.is_null()
            && let Err(err) = result
        {
            link.last_sync = crate::safe_error(mesh_error(err));
        }
    }
}

fn import(w: &mut Workspace, update: Update) -> Result<Value> {
    let id = &update.host_id;
    let mut host: Host = serde_json::from_slice(&update.metadata).map_err(|_| invalid())?;
    ensure!(host.id == *id && !host.protected, "INVALID_ARGUMENT");
    // Reuse the catalog's endpoint, fingerprint and length checks before insert.
    Host::from_request(&serde_json::to_value(&host)?)?;
    let key = if let Some(c) = update.credential {
        ensure!(c.id == *id, "FORBIDDEN");
        let key: Credentials = serde_json::from_slice(&c.bytes).map_err(|_| invalid())?;
        match &key {
            Credentials::Password { secret } => ensure!(
                !secret.is_empty() && secret.len() <= 4096,
                "INVALID_ARGUMENT"
            ),
            Credentials::Key { pem, passphrase } => ensure!(
                pem.contains("PRIVATE KEY") && passphrase.as_ref().is_none_or(|s| s.len() <= 4096),
                "INVALID_ARGUMENT"
            ),
        }
        Some(key)
    } else {
        None
    };
    ensure!(!w.catalog.keys.contains_key(id), "DUPLICATE_ID");
    // A forgotten host may still be named in an older grant. Never silently
    // attach an imported identity to those rights, even if the grant is expired.
    let grants = w.catalog.store.agents()?;
    ensure!(
        !grants
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .any(|a| a["host_ids"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|v| v == id))),
        "DUPLICATE_ID"
    );
    host.protected = false;
    w.catalog.store.insert(&host, None)?;
    let credential = key.is_some();
    if let Some(key) = key {
        w.catalog.keys.insert(id.clone(), key);
    }
    Ok(json!({"host_id":id,"version":update.version,"credential":credential}))
}

fn check_agent(w: &Workspace, token: &str) -> Result<()> {
    let link = w.peers.paired()?;
    let actor = w
        .catalog
        .store
        .authenticate(token, true, &Value::Null)
        .map_err(|_| anyhow!("FORBIDDEN"))?;
    ensure!(
        !actor.owner
            && !actor.local
            && actor.hosts.len() == 1
            && actor.hosts.first() == link.host_id.as_ref(),
        "FORBIDDEN"
    );
    w.catalog.store.host(&actor.hosts[0])?;
    Ok(())
}

// Keep the spawn boundary synchronous so the compiler can establish Send for
// the engine dispatcher independently of the RPC handler's future.
fn spawn_rpc(
    weak: WeakState,
    node: Arc<Node>,
    listener: Listener,
    token: Zeroizing<String>,
    clock: Instant,
) {
    tokio::spawn(serve(weak, node, listener, token, clock));
}

async fn serve(
    weak: WeakState,
    node: Arc<Node>,
    listener: Listener,
    token: Zeroizing<String>,
    clock: Instant,
) {
    loop {
        let result = node
            .serve_rpc(&listener, |bytes| async {
                let state = weak.upgrade().ok_or(MeshError::Revoked)?;
                let request: Value = serde_json::from_slice(&Zeroizing::new(bytes))
                    .map_err(|_| MeshError::Invalid)?;
                let allowed = {
                    let w = state.lock().await;
                    w.peers
                        .paired()
                        .is_ok_and(|l| Arc::ptr_eq(&l.rpc, &node) && allowed_request(l, &request))
                        && check_agent(&w, &token).is_ok()
                };
                let reply = if allowed {
                    engine::agent_request(&state, token.to_string(), request, clock).await
                } else {
                    crate::safe_error(anyhow!("FORBIDDEN"))
                };
                serde_json::to_vec(&reply).map_err(|_| MeshError::Invalid)
            })
            .await;
        match result {
            Err(MeshError::Revoked) => return,
            // Bound repeated handshake failures. Never retry a dispatched request.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            Ok(()) => {}
        }
    }
}

fn allowed_request(link: &Link, req: &Value) -> bool {
    let Some(op) = req["op"].as_str() else {
        return false;
    };
    if req
        .get("host_id")
        .is_some_and(|id| id.as_str() != link.host_id.as_deref())
        || [
            "viewer",
            "demo_as",
            "token",
            "agent_token",
            "worker_token",
            "web",
            "auth",
        ]
        .iter()
        .any(|key| req.get(key).is_some())
    {
        return false;
    }
    matches!(
        op,
        "whoami"
            | "status"
            | "hosts"
            | "sessions"
            | "tasks"
            | "operation"
            | "open"
            | "session"
            | "memory"
            | "remember"
            | "observe"
            | "input"
            | "resize"
            | "heartbeat"
            | "close"
            | "claim"
            | "accept"
            | "handoff"
    )
}
