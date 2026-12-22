//! Explicit, local-owner-only pairing. Network tasks hold weak workspace references.
use crate::{
    Actor, Credentials, Host, as_id, catalog,
    engine::{self, Shared, Workspace},
    invalid,
    store::{PeerProgress, PeerRecord},
    text_field,
};
use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use nyoru_mesh::{
    Error as MeshError, IdentityMaterial, Listener, Node, RelayTicket, RpcDirection, RpcProgress,
    Scope, Update,
};
use nyoru_protocol::create_private;
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex as StdMutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

type WeakState = Weak<Mutex<Workspace>>;

const SYNC_CERT: &str = "peer-sync.cert";
const SYNC_KEY: &str = "peer-sync.key";
const RPC_CERT: &str = "peer-rpc.cert";
const RPC_KEY: &str = "peer-rpc.key";

fn peer_file(home: &Path, name: &str) -> std::path::PathBuf {
    home.join(name)
}

pub(crate) fn clear_persisted(home: &Path) -> Result<()> {
    for name in [SYNC_CERT, SYNC_KEY, RPC_CERT, RPC_KEY] {
        let path = peer_file(home, name);
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn save_identity(home: &Path, cert_name: &str, key_name: &str, node: &Node) -> Result<()> {
    let material = node.identity_material();
    create_private(&peer_file(home, cert_name), &material.certificate)?;
    if let Err(error) = create_private(&peer_file(home, key_name), material.private_key.as_ref()) {
        let _ = fs::remove_file(peer_file(home, cert_name));
        return Err(error);
    }
    Ok(())
}

fn load_identity(home: &Path, cert_name: &str, key_name: &str) -> Result<IdentityMaterial> {
    Ok(IdentityMaterial {
        certificate: fs::read(peer_file(home, cert_name))?,
        private_key: fs::read(peer_file(home, key_name))?.into(),
    })
}

pub struct Peers {
    link: Option<Link>,
    progress: Arc<PeerProgress>,
}

#[derive(Default)]
struct RpcCounters {
    sent: u64,
    received: u64,
}

struct Link {
    workspace: String,
    device: Arc<engine::Device>,
    sync: Arc<Node>,
    rpc: Arc<Node>,
    peer_sync_anchor: Vec<u8>,
    peer_rpc_anchor: Vec<u8>,
    sync_version: u64,
    host_id: Option<String>,
    peer_device: Option<String>,
    credential: bool,
    sync_addr: Option<SocketAddr>,
    rpc_addr: Option<SocketAddr>,
    last_sync: Value,
    imported_key: bool,
    exclusive: Option<Exclusive>,
    rpc_progress: Arc<StdMutex<RpcCounters>>,
}

/// Holder of the strict host-level exclusive that the paired peer adjudicates
/// as the designated coordinator. In-memory: it dies with the pairing.
#[derive(PartialEq)]
enum Exclusive {
    Requesting,
    Local,
    Peer,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.sync.revoke();
        self.rpc.revoke();
    }
}

impl Peers {
    pub fn new(progress: Arc<PeerProgress>) -> Self {
        Self {
            link: None,
            progress,
        }
    }

    fn rpc_progress(
        progress: &Arc<PeerProgress>,
        counters: Arc<StdMutex<RpcCounters>>,
    ) -> Result<RpcProgress> {
        let (sent, received) = {
            let counters = counters
                .lock()
                .map_err(|_| anyhow!("PEER_PROGRESS_LOCKED"))?;
            (counters.sent, counters.received)
        };
        let store = progress.clone();
        let state = counters.clone();
        Ok(RpcProgress {
            sent,
            received,
            save: Box::new(move |direction, value| {
                store
                    .save_rpc(matches!(direction, RpcDirection::Sent), value)
                    .map_err(|_| MeshError::Transport)?;
                let mut counters = state.lock().map_err(|_| MeshError::Transport)?;
                match direction {
                    RpcDirection::Sent => counters.sent = value,
                    RpcDirection::Received => counters.received = value,
                }
                Ok(())
            }),
        })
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
        let exclusive = match l.exclusive {
            Some(Exclusive::Local) => json!("local"),
            Some(Exclusive::Peer) => json!("peer"),
            None | Some(Exclusive::Requesting) => Value::Null,
        };
        let sync = STANDARD.encode(l.sync.anchor());
        let rpc = STANDARD.encode(l.rpc.anchor());
        json!({
            "initialized":true, "paired":l.host_id.is_some(),
            "invite":{
                "workspace":l.workspace,"sync":sync,"rpc":rpc,
                "device":l.device.id,"device_key":l.device.public(),
                "proof":l.device.sign(&format!("{}|{}|{}", l.workspace, sync, rpc)),
            },
            "peer_device":l.peer_device,
            "host_id":l.host_id,"credential":l.credential,
            "sync_addr":l.sync_addr,"rpc_addr":l.rpc_addr,"last_sync":l.last_sync,
            "exclusive":exclusive,
            "exclusive_pending":l.exclusive == Some(Exclusive::Requesting),
        })
    }

    fn record(&self) -> Result<PeerRecord> {
        let link = self.paired()?;
        let rpc_progress = link
            .rpc_progress
            .lock()
            .map_err(|_| anyhow!("PEER_PROGRESS_LOCKED"))?;
        Ok(PeerRecord {
            workspace: link.workspace.clone(),
            host_id: link
                .host_id
                .clone()
                .ok_or_else(|| anyhow!("PEER_UNPAIRED"))?,
            peer_device: link
                .peer_device
                .clone()
                .ok_or_else(|| anyhow!("PEER_UNPAIRED"))?,
            credential: link.credential,
            sync_anchor: link.peer_sync_anchor.clone(),
            rpc_anchor: link.peer_rpc_anchor.clone(),
            imported_key: link.imported_key,
            sync_version: link.sync_version,
            rpc_sent: rpc_progress.sent,
            rpc_received: rpc_progress.received,
        })
    }

    fn persist_identities(&self, home: &Path) -> Result<()> {
        let link = self.paired()?;
        save_identity(home, SYNC_CERT, SYNC_KEY, &link.sync)?;
        if let Err(error) = save_identity(home, RPC_CERT, RPC_KEY, &link.rpc) {
            let _ = fs::remove_file(peer_file(home, SYNC_CERT));
            let _ = fs::remove_file(peer_file(home, SYNC_KEY));
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn restore(
        home: &Path,
        device: Arc<engine::Device>,
        record: PeerRecord,
        progress: Arc<PeerProgress>,
    ) -> Result<Self> {
        ensure!(
            valid_pair_id(&record.workspace) && valid_pair_id(&record.host_id),
            "INVALID_ARGUMENT"
        );
        ensure!(
            record.peer_device.len() == 64
                && record
                    .peer_device
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "INVALID_ARGUMENT"
        );
        ensure!(
            valid_anchor(&record.sync_anchor)
                && valid_anchor(&record.rpc_anchor)
                && record.sync_anchor != record.rpc_anchor,
            "INVALID_ARGUMENT"
        );
        let sync = Arc::new(
            Node::from_identity(
                record.workspace.clone(),
                load_identity(home, SYNC_CERT, SYNC_KEY)?,
            )
            .map_err(mesh_error)?,
        );
        let rpc = Arc::new(
            Node::from_identity(
                record.workspace.clone(),
                load_identity(home, RPC_CERT, RPC_KEY)?,
            )
            .map_err(mesh_error)?,
        );
        let mut scope = Scope::host(&record.host_id);
        if record.credential {
            scope = scope.with_credential(&record.host_id);
        }
        sync.pair(&record.sync_anchor, [scope])
            .map_err(mesh_error)?;
        sync.restore_version(&record.host_id, record.sync_version)
            .map_err(mesh_error)?;
        let rpc_counters = Arc::new(StdMutex::new(RpcCounters {
            sent: record.rpc_sent,
            received: record.rpc_received,
        }));
        rpc.pair_rpc_with_progress(
            &record.rpc_anchor,
            Some(Self::rpc_progress(&progress, rpc_counters.clone())?),
        )
        .map_err(mesh_error)?;
        Ok(Self {
            link: Some(Link {
                workspace: record.workspace,
                device,
                sync,
                rpc,
                peer_sync_anchor: record.sync_anchor.clone(),
                peer_rpc_anchor: record.rpc_anchor.clone(),
                sync_version: record.sync_version,
                host_id: Some(record.host_id),
                peer_device: Some(record.peer_device),
                credential: record.credential,
                sync_addr: None,
                rpc_addr: None,
                last_sync: Value::Null,
                imported_key: record.imported_key,
                exclusive: None,
                rpc_progress: rpc_counters,
            }),
            progress,
        })
    }

    fn clear(&mut self) {
        self.link.take();
    }

    fn pair(&mut self, req: &Value) -> Result<Value> {
        let link = self.link.as_mut().ok_or_else(|| anyhow!("PEER_UNPAIRED"))?;
        ensure!(link.host_id.is_none(), "PEER_ALREADY_PAIRED");
        let invite = &req["invite"];
        ensure!(as_id(&invite["workspace"])? == link.workspace, "FORBIDDEN");
        let sync_text = text_field(invite, "sync", 5500)?;
        let rpc_text = text_field(invite, "rpc", 5500)?;
        let sync = STANDARD.decode(sync_text).map_err(|_| invalid())?;
        let rpc = STANDARD.decode(rpc_text).map_err(|_| invalid())?;
        ensure!(
            sync != rpc && sync != link.rpc.anchor() && rpc != link.sync.anchor(),
            "INVALID_ARGUMENT"
        );
        // 联合恢复（Q52/Q63）依赖的持久设备身份：绑定对方不可伪造的
        // Ed25519 指纹，须在配对握手内验签。
        let peer_device = text_field(invite, "device", 64)?;
        let peer_key = text_field(invite, "device_key", 128)?;
        let peer_proof = text_field(invite, "proof", 128)?;
        ensure!(
            engine::verify_proof(
                peer_device,
                peer_key,
                peer_proof,
                &format!("{}|{}|{}", link.workspace, sync_text, rpc_text)
            ),
            "FORBIDDEN"
        );
        let id = as_id(&req["host_id"])?;
        let credential = wants_key(req)?;
        let mut scope = Scope::host(id);
        if credential {
            scope = scope.with_credential(id);
        }
        // A partial pairing must never leave an operable channel.
        let rpc_progress = Self::rpc_progress(&self.progress, link.rpc_progress.clone())?;
        if let Err(error) = link
            .sync
            .pair(&sync, [scope])
            .and_then(|_| link.rpc.pair_rpc_with_progress(&rpc, Some(rpc_progress)))
        {
            self.link = None;
            return Err(mesh_error(error));
        }
        link.host_id = Some(id.to_owned());
        link.credential = credential;
        link.peer_device = Some(peer_device.to_owned());
        link.peer_sync_anchor = sync;
        link.peer_rpc_anchor = rpc;
        Ok(self.info())
    }

    /// Coordinator decision for the paired host's strict exclusive. A grant
    /// to the peer is idempotent; the local holder always refuses.
    fn grant_exclusive(&mut self, host: &str) -> Value {
        let Some(link) = self
            .link
            .as_mut()
            .filter(|l| l.host_id.as_deref() == Some(host))
        else {
            return crate::safe_error(anyhow!("FORBIDDEN"));
        };
        // 双方都在等确认时，按已验签的设备 ID 排序。较小的一方保留申请。
        // 身份一致或缺失时不能确认唯一胜者，拒绝给对端授权。
        if link.exclusive == Some(Exclusive::Local)
            || (link.exclusive == Some(Exclusive::Requesting)
                && link
                    .peer_device
                    .as_ref()
                    .is_none_or(|peer| link.device.id <= *peer))
        {
            return crate::safe_error(anyhow!("EXCLUSIVE_HELD"));
        }
        link.exclusive = Some(Exclusive::Peer);
        nyoru_protocol::ok(json!({"host_id": host, "holder": "peer"}))
    }
}

fn wants_key(req: &Value) -> Result<bool> {
    req.get("credential")
        .map_or(Ok(false), |v| v.as_bool().ok_or_else(invalid))
}

fn valid_pair_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn valid_anchor(anchor: &[u8]) -> bool {
    !anchor.is_empty() && anchor.len() <= 4096
}

fn address(req: &Value, field: &str) -> Result<SocketAddr> {
    let addr: SocketAddr = text_field(req, field, 80)?.parse().map_err(|_| invalid())?;
    ensure!(field == "bind" || addr.port() != 0, "INVALID_ARGUMENT");
    Ok(addr)
}

fn relay_ticket(req: &Value) -> Result<Option<RelayTicket>> {
    let fields = ["relay_addr", "relay_route", "relay_token"];
    let present = fields
        .iter()
        .filter(|field| req.get(*field).is_some())
        .count();
    if present == 0 {
        return Ok(None);
    }
    ensure!(present == fields.len(), "INVALID_ARGUMENT");
    let addr: SocketAddr = text_field(req, "relay_addr", 80)?
        .parse()
        .map_err(|_| invalid())?;
    let route = text_field(req, "relay_route", 128)?;
    let token = text_field(req, "relay_token", 256)?;
    Ok(Some(
        RelayTicket::new(addr, route, token.as_bytes()).map_err(mesh_error)?,
    ))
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
                device: w.device.clone(),
                sync,
                rpc,
                peer_sync_anchor: vec![],
                peer_rpc_anchor: vec![],
                sync_version: 0,
                host_id: None,
                peer_device: None,
                credential: false,
                sync_addr: None,
                rpc_addr: None,
                last_sync: Value::Null,
                imported_key: false,
                exclusive: None,
                rpc_progress: Arc::new(StdMutex::new(RpcCounters::default())),
            });
            Ok(w.peers.info())
        }
        "peer_pair" => {
            let mut w = state.lock().await;
            let result = w.peers.pair(req)?;
            let record = w.peers.record()?;
            if let Err(error) = w
                .peers
                .persist_identities(&w.home)
                .and_then(|_| w.catalog.store.peer_save(&record))
            {
                w.peers.clear();
                let _ = clear_persisted(&w.home);
                let _ = w.catalog.store.peer_delete();
                return Err(error);
            }
            Ok(result)
        }
        "peer_revoke" => {
            let mut w = state.lock().await;
            let imported_host = if let Some(link) = w.peers.link.as_ref()
                && link.imported_key
                && let Some(id) = &link.host_id
            {
                Some(id.clone())
            } else {
                None
            };
            if let Some(id) = imported_host {
                w.catalog.keys.remove(&id);
            }
            w.peers.clear();
            w.catalog.store.peer_delete()?;
            clear_persisted(&w.home)?;
            Ok(json!({"revoked":true}))
        }
        "peer_send" => send(state, req).await,
        "peer_exclusive" => exclusive(state, req).await,
        "peer_listen" => listen(state, req, clock).await,
        "peer_rpc" => {
            let relay = relay_ticket(req)?;
            let addr = relay.is_none().then(|| address(req, "addr")).transpose()?;
            let node = state.lock().await.peers.paired()?.rpc.clone();
            ensure!(req["request"].is_object(), "INVALID_ARGUMENT");
            let request = Zeroizing::new(serde_json::to_vec(&req["request"])?);
            let reply = Zeroizing::new(
                match relay.as_ref() {
                    Some(ticket) => node.rpc_via_relay(ticket, &request).await,
                    None => {
                        node.rpc(addr.expect("direct address is present"), &request)
                            .await
                    }
                }
                .map_err(mesh_error)?,
            );
            serde_json::from_slice(&reply).map_err(|_| anyhow!("RESULT_UNKNOWN"))
        }
        _ => bail!("UNKNOWN_OPERATION"),
    }
}

async fn send(state: &Shared, req: &Value) -> Result<Value> {
    let id = as_id(&req["host_id"])?;
    let relay = relay_ticket(req)?;
    let addr = relay.is_none().then(|| address(req, "addr")).transpose()?;
    let version = req["version"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(invalid)?;
    let credential = wants_key(req)?;
    // A stash transfer re-seals the selected credential: the delegated
    // device only ever receives ciphertext plus delivery metadata.
    let passphrase = match req.get("vault_passphrase") {
        Some(_) => {
            ensure!(credential, "INVALID_ARGUMENT");
            Some(Zeroizing::new(
                text_field(req, "vault_passphrase", 1024)?.to_owned(),
            ))
        }
        None => None,
    };
    let (node, host, key) = {
        let w = state.lock().await;
        let link = w.peers.paired()?;
        ensure!(
            link.host_id.as_deref() == Some(id) && (!credential || link.credential),
            "FORBIDDEN"
        );
        let mut host = w.catalog.store.host(id)?;
        // Direct selection keeps the existing behavior; sealed vault entries
        // are local to this device and only travel re-sealed.
        host.protected = false;
        host.keychain = false;
        let key = if credential {
            let key = w
                .catalog
                .keys
                .get(id)
                .ok_or_else(|| anyhow!("CREDENTIAL_REQUIRED"))?;
            // Check before sealing too. The recipient cannot inspect encrypted
            // agent references, filesystem paths or interactive answers.
            ensure!(
                matches!(key, Credentials::Password { .. } | Credentials::Key { .. }),
                "FORBIDDEN"
            );
            Some(key.clone())
        } else {
            None
        };
        (link.sync.clone(), host, key)
    };
    let sealed = passphrase.is_some();
    let mut host = host;
    let update = match passphrase {
        Some(passphrase) => {
            let key = key.ok_or_else(|| anyhow!("CREDENTIAL_REQUIRED"))?;
            let (_, cipher) = catalog::seal(key, passphrase).await?;
            host.protected = true;
            Update::host(id, version, serde_json::to_vec(&host)?).with_credential(id, cipher)
        }
        None => {
            let mut update = Update::host(id, version, serde_json::to_vec(&host)?);
            if let Some(key) = key {
                update = update.with_credential(id, serde_json::to_vec(&key)?);
            }
            update
        }
    };
    match relay.as_ref() {
        Some(ticket) => node.send_via_relay(ticket, &update).await,
        None => {
            node.send(addr.expect("direct address is present"), &update)
                .await
        }
    }
    .map_err(mesh_error)?;
    let mut result = json!({"host_id":id,"version":version,"credential":credential});
    if sealed {
        result["sealed"] = json!(true);
    }
    Ok(result)
}

// B10: the paired peer is the designated coordinator for the strict
// host-level exclusive. Without its live confirmation the operation cannot
// begin; the current holder is unaffected by coordinator availability.
async fn exclusive(state: &Shared, req: &Value) -> Result<Value> {
    let id = as_id(&req["host_id"])?;
    let relay = relay_ticket(req)?;
    let addr = relay.is_none().then(|| address(req, "addr")).transpose()?;
    let node = {
        let mut w = state.lock().await;
        let link = w
            .peers
            .link
            .as_mut()
            .filter(|l| l.host_id.is_some())
            .ok_or_else(|| anyhow!("PEER_UNPAIRED"))?;
        ensure!(link.host_id.as_deref() == Some(id), "FORBIDDEN");
        match link.exclusive {
            Some(Exclusive::Local) => return Ok(json!({"host_id": id, "holder": "local"})),
            Some(Exclusive::Peer | Exclusive::Requesting) => bail!("EXCLUSIVE_HELD"),
            None => link.exclusive = Some(Exclusive::Requesting),
        }
        link.rpc.clone()
    };
    // 等待网络时不持锁。回包只能完成原配对中尚未让给对端的这次申请。
    let result = request_exclusive(&node, addr, relay.as_ref(), id).await;
    let mut w = state.lock().await;
    let link = w
        .peers
        .link
        .as_mut()
        .filter(|l| l.host_id.as_deref() == Some(id) && Arc::ptr_eq(&l.rpc, &node))
        .ok_or_else(|| anyhow!("FORBIDDEN"))?;
    ensure!(
        link.exclusive == Some(Exclusive::Requesting),
        "EXCLUSIVE_HELD"
    );
    link.exclusive = result.is_ok().then_some(Exclusive::Local);
    result?;
    Ok(json!({"host_id": id, "holder": "local"}))
}

async fn request_exclusive(
    node: &Node,
    addr: Option<SocketAddr>,
    relay: Option<&RelayTicket>,
    id: &str,
) -> Result<()> {
    let request = Zeroizing::new(serde_json::to_vec(
        &json!({"op":"exclusive_grant","host_id":id}),
    )?);
    let reply: Value = match match relay {
        Some(ticket) => node.rpc_via_relay(ticket, &request).await,
        None => {
            node.rpc(addr.expect("direct address is present"), &request)
                .await
        }
    } {
        Ok(reply) => {
            serde_json::from_slice(&Zeroizing::new(reply)).map_err(|_| anyhow!("RESULT_UNKNOWN"))?
        }
        // The grant may have reached the coordinator: never silently retry.
        Err(MeshError::Unknown) => bail!("RESULT_UNKNOWN"),
        // No coordinator confirmation: the strict exclusive cannot begin.
        Err(_) => bail!("PEER_UNREACHABLE"),
    };
    if reply["ok"] != true {
        let code = reply["code"].as_str().unwrap_or("FORBIDDEN");
        ensure!(
            code.len() <= 42 && code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'),
            "FORBIDDEN"
        );
        bail!(code.to_owned());
    }
    ensure!(
        reply["data"]["host_id"] == *id && reply["data"]["holder"] == "peer",
        "FORBIDDEN"
    );
    Ok(())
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
    let relay = relay_ticket(req)?;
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
    if let Some(ticket) = relay {
        let addr = ticket.address();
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
            spawn_rpc_relay(weak, node, ticket, token, clock);
        } else {
            ensure!(Arc::ptr_eq(&link.sync, &node), "PEER_UNPAIRED");
            ensure!(link.sync_addr.is_none(), "PEER_LISTENING");
            link.sync_addr = Some(addr);
            link.last_sync = Value::Null;
            tokio::spawn(receive_relay(weak, node, ticket));
        }
        return Ok(json!({"kind":kind,"transport":"relay","addr":addr}));
    }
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
    let weak_for_apply = weak.clone();
    let node_for_apply = node.clone();
    let receive = node.receive_with(&listener, move |update| {
        apply_update(weak_for_apply, node_for_apply, update)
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

async fn receive_relay(weak: WeakState, node: Arc<Node>, ticket: RelayTicket) {
    let weak_for_apply = weak.clone();
    let node_for_apply = node.clone();
    let receive = node.receive_via_relay_with(&ticket, move |update| {
        apply_update(weak_for_apply, node_for_apply, update)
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

async fn apply_update(
    weak: WeakState,
    node: Arc<Node>,
    update: Update,
) -> std::result::Result<(), MeshError> {
    let state = weak.upgrade().ok_or(MeshError::Revoked)?;
    let mut w = state.lock().await;
    let link = w.peers.paired().map_err(|_| MeshError::Revoked)?;
    if !Arc::ptr_eq(&link.sync, &node) {
        return Err(MeshError::Revoked);
    }
    let version = update.version;
    let result = import(&mut w, update);
    let imported = result.as_ref().is_ok_and(|data| data["credential"] == true);
    let last_sync = match result {
        Ok(data) => nyoru_protocol::ok(data),
        Err(err) => crate::safe_error(err),
    };
    if imported {
        if let Some(link) = w.peers.link.as_mut() {
            link.imported_key = true;
        }
        let record = w.peers.record().map_err(|_| MeshError::Protocol)?;
        w.catalog
            .store
            .peer_save(&record)
            .map_err(|_| MeshError::Protocol)?;
    }
    if let Some(link) = w.peers.link.as_mut() {
        link.sync_version = link.sync_version.max(version);
    }
    let record = w.peers.record().map_err(|_| MeshError::Protocol)?;
    w.catalog
        .store
        .peer_save(&record)
        .map_err(|_| MeshError::Protocol)?;
    let link = w.peers.link.as_mut().unwrap();
    link.last_sync = last_sync;
    if link.last_sync["ok"] == true {
        Ok(())
    } else {
        Err(MeshError::Denied)
    }
}

fn import(w: &mut Workspace, update: Update) -> Result<Value> {
    let id = &update.host_id;
    let mut host: Host = serde_json::from_slice(&update.metadata).map_err(|_| invalid())?;
    ensure!(host.id == *id, "INVALID_ARGUMENT");
    // A peer cannot opt this machine into loading or deleting a local OS entry.
    ensure!(!host.keychain, "FORBIDDEN");
    // Reuse the catalog's endpoint, fingerprint and length checks before insert.
    Host::from_request(&serde_json::to_value(&host)?)?;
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
    if host.protected {
        // Stash import: only ciphertext and delivery metadata, never a usable
        // key. Nothing on this device can decrypt without the passphrase that
        // travels out of band to the designated receiver.
        let sealed = update.credential.ok_or_else(invalid)?;
        ensure!(sealed.id == *id, "FORBIDDEN");
        ensure!(nyoru_vault::is_sealed(&sealed.bytes), "INVALID_ARGUMENT");
        w.catalog.store.insert(&host, Some(sealed.bytes.to_vec()))?;
        return Ok(json!({"host_id":id,"version":update.version,"credential":true,"sealed":true}));
    }
    let key = if let Some(c) = update.credential {
        ensure!(c.id == *id, "FORBIDDEN");
        let key: Credentials = serde_json::from_slice(&c.bytes).map_err(|_| invalid())?;
        match &key {
            Credentials::Password { .. } | Credentials::Key { .. } => {
                catalog::validate_credential(&key)?;
            }
            // Local ssh-agent references, local key file paths, and interactive
            // 2FA answers must never be accepted or synced across paired devices.
            Credentials::Agent
            | Credentials::KeyFile { .. }
            | Credentials::KeyboardInteractive { .. } => bail!("INVALID_ARGUMENT"),
        }
        Some(key)
    } else {
        None
    };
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

fn spawn_rpc_relay(
    weak: WeakState,
    node: Arc<Node>,
    ticket: RelayTicket,
    token: Zeroizing<String>,
    clock: Instant,
) {
    tokio::spawn(serve_relay(weak, node, ticket, token, clock));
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
                // B10: the strict-exclusive grant is a pairing-level decision
                // adjudicated by the live coordinator under the workspace lock.
                // It never runs as the listening Agent.
                let grant = {
                    let mut w = state.lock().await;
                    let (host, asker) = w
                        .peers
                        .link
                        .as_ref()
                        .filter(|l| Arc::ptr_eq(&l.rpc, &node))
                        .map_or((None, None), |l| (l.host_id.clone(), l.peer_device.clone()));
                    match host {
                        Some(host) if grant_request(&request, &host) => {
                            Some(w.peers.grant_exclusive(&host))
                        }
                        _ => asker.and_then(|asker| recovery_peer(&mut w, &asker, &request)),
                    }
                };
                let reply = match grant {
                    Some(reply) => reply,
                    None => {
                        let allowed = {
                            let w = state.lock().await;
                            w.peers.paired().is_ok_and(|l| {
                                Arc::ptr_eq(&l.rpc, &node) && allowed_request(l, &request)
                            }) && check_agent(&w, &token).is_ok()
                        };
                        if allowed {
                            engine::agent_request(&state, token.to_string(), request, clock).await
                        } else {
                            crate::safe_error(anyhow!("FORBIDDEN"))
                        }
                    }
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

async fn serve_relay(
    weak: WeakState,
    node: Arc<Node>,
    ticket: RelayTicket,
    token: Zeroizing<String>,
    clock: Instant,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let weak_for_call = weak.clone();
        let node_for_call = node.clone();
        let token_for_call = token.clone();
        let result = node
            .serve_rpc_via_relay(&ticket, move |bytes| async move {
                let state = weak_for_call.upgrade().ok_or(MeshError::Revoked)?;
                let request: Value = serde_json::from_slice(&Zeroizing::new(bytes))
                    .map_err(|_| MeshError::Invalid)?;
                let grant = {
                    let mut w = state.lock().await;
                    let (host, asker) = w
                        .peers
                        .link
                        .as_ref()
                        .filter(|l| Arc::ptr_eq(&l.rpc, &node_for_call))
                        .map_or((None, None), |l| (l.host_id.clone(), l.peer_device.clone()));
                    match host {
                        Some(host) if grant_request(&request, &host) => {
                            Some(w.peers.grant_exclusive(&host))
                        }
                        _ => asker.and_then(|asker| recovery_peer(&mut w, &asker, &request)),
                    }
                };
                let reply = match grant {
                    Some(reply) => reply,
                    None => {
                        let allowed = {
                            let w = state.lock().await;
                            w.peers.paired().is_ok_and(|l| {
                                Arc::ptr_eq(&l.rpc, &node_for_call) && allowed_request(l, &request)
                            }) && check_agent(&w, &token_for_call).is_ok()
                        };
                        if allowed {
                            engine::agent_request(
                                &state,
                                token_for_call.to_string(),
                                request,
                                clock,
                            )
                            .await
                        } else {
                            crate::safe_error(anyhow!("FORBIDDEN"))
                        }
                    }
                };
                serde_json::to_vec(&reply).map_err(|_| MeshError::Invalid)
            })
            .await;
        match result {
            Err(MeshError::Revoked) => return,
            // Only reconnect the passive listener. Never replay a call.
            Err(_) => {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
            Ok(()) => backoff = Duration::from_secs(1),
        }
    }
}

// 配对层的联合恢复消息（Q52/Q63）：指定确认设备本地裁决，发起方仅经
// RPC 链路转 ask / poll。严格独占仍是配对层唯一的另一类决策。
fn recovery_peer(w: &mut Workspace, asker: &str, req: &Value) -> Option<Value> {
    if !matches!(
        req["op"].as_str(),
        Some("recovery_ask") | Some("recovery_poll")
    ) {
        return None;
    }
    let result = (|| -> Result<Value> {
        let device = w.device.id.clone();
        let Some((workspace, devices, required)) = w.catalog.store.recovery_config()? else {
            bail!("RECOVERY_NOT_CONFIGURED")
        };
        ensure!(as_id(&req["workspace"])? == workspace, "FORBIDDEN");
        let ids = engine::cohort(&devices)?;
        ensure!(ids.len() as u64 >= required, "RECOVERY_NOT_CONFIGURED");
        // 转发方与本机都必须是名单内设备；接入候选按定义是新设备，不做名单校验。
        ensure!(
            ids.iter().any(|id| id == asker) && ids.contains(&device),
            "RECOVERY_NOT_DESIGNATED"
        );
        let intake = as_id(&req["intake"])?;
        match req["op"].as_str() {
            Some("recovery_ask") => {
                ensure!(
                    req.as_object().is_some_and(|m| m.len() == 4),
                    "INVALID_ARGUMENT"
                );
                let candidate = engine::device_id(&req["device"])?;
                w.catalog
                    .store
                    .recovery_request_upsert(&workspace, intake, candidate, asker)?;
                Ok(nyoru_protocol::ok(json!({
                    "workspace":workspace,"intake":intake,"pending":true
                })))
            }
            _ => {
                ensure!(
                    req.as_object().is_some_and(|m| m.len() == 3),
                    "INVALID_ARGUMENT"
                );
                let (target, confirmed, proof) = w
                    .catalog
                    .store
                    .recovery_request(&workspace, intake)?
                    .ok_or_else(|| anyhow!("NOT_FOUND"))?;
                Ok(nyoru_protocol::ok(json!({
                    "workspace":workspace,"intake":intake,
                    "confirmed":confirmed,
                    "device":target,
                    "confirm":proof,
                })))
            }
        }
    })();
    Some(result.unwrap_or_else(crate::safe_error))
}

// Only the grant target travels: op plus the paired host, nothing else.
fn grant_request(req: &Value, host: &str) -> bool {
    req.as_object().is_some_and(|m| m.len() == 2)
        && req["op"] == "exclusive_grant"
        && req["host_id"].as_str() == Some(host)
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
