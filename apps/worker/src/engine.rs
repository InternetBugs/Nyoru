use crate::{
    Actor, as_id,
    catalog::{self, Catalog, Host},
    safe_error,
    session::Session,
    store::Store,
    text_field,
};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use nyoru_protocol::{Envelope, ok};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Instant,
};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

pub type Shared = Arc<Mutex<Workspace>>;
pub struct Workspace {
    pub catalog: Catalog,
    pub peers: crate::peer::Peers,
    stopping: bool,
    in_flight: usize,
    sessions: Vec<Session>,
    demo: bool,
    receipts: VecDeque<(String, String, Value)>,
}

fn now(clock: Instant) -> u64 {
    clock.elapsed().as_millis() as u64
}

fn ssh_failure(e: anyhow::Error) -> anyhow::Error {
    let m = e.root_cause().to_string();
    anyhow::anyhow!(if m.contains("指纹") {
        "FINGERPRINT_CHANGED"
    } else if m.contains("认证") || m.contains("身份") || m.contains("私钥") {
        "SSH_AUTH"
    } else {
        "SSH_FAILED"
    })
}

impl Workspace {
    pub fn new(store: Store, demo: bool) -> Self {
        let sessions = if demo { vec![Session::demo(0)] } else { vec![] };
        Self {
            peers: crate::peer::Peers::new(),
            stopping: false,
            in_flight: 0,
            catalog: Catalog {
                store,
                keys: HashMap::new(),
            },
            sessions,
            demo,
            receipts: VecDeque::new(),
        }
    }
    fn add(&mut self, s: Session, actor: &Actor) -> Result<Value> {
        while self.sessions.len() >= 24 {
            let Some(idx) = self.sessions.iter().position(|v| v.ended()) else {
                bail!("LIMIT_REACHED")
            };
            self.sessions.remove(idx);
        }
        let info = s.info(actor);
        self.sessions.push(s);
        Ok(info)
    }
    fn update(&mut self, ms: u64) {
        for s in &mut self.sessions {
            s.update(ms);
        }
    }
    fn visible(&self, actor: &Actor) -> Value {
        Value::Array(
            self.sessions
                .iter()
                .rev()
                .filter(|s| s.can_view(actor))
                .map(|s| s.info(actor))
                .collect(),
        )
    }
    fn identity(&self, actor: &Actor) -> Value {
        json!({"id":actor.id,"instance_id":actor.id,"owner":actor.owner,"role":if actor.owner{"owner"}else if actor.write{"operate"}else{"observe"},"local":actor.local,"demo":self.demo,"version":env!("CARGO_PKG_VERSION")})
    }
    async fn local(&mut self, actor: &Actor, req: &Value, op: &str, ms: u64) -> Result<Value> {
        self.update(ms);
        let db = &self.catalog.store;
        match op {
            "shutdown" if actor.local => {
                ensure!(
                    self.in_flight == 0 && self.sessions.iter().all(|s| s.ended() || s.is_demo()),
                    "WORKSPACE_BUSY"
                );
                self.stopping = true;
                Ok(json!({"stopping":true}))
            }
            "whoami" | "status" => Ok(self.identity(actor)),
            "hosts" => self.catalog.list(actor, req),
            "sessions" | "tasks" => Ok(self.visible(actor)),
            "prepare" => {
                let hosts = self.catalog.list(actor, req)?;
                let mut sessions = self.visible(actor);
                sessions.as_array_mut().unwrap().retain(|s| {
                    (s["demo"] == true && req["query"].as_str().unwrap_or_default().is_empty())
                        || hosts
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|h| h["id"] == s["host_id"])
                });
                Ok(json!({"hosts":hosts,"sessions":sessions}))
            }
            "operation" => db.outcome(&actor.id, as_id(&req["id"])?),
            "agents" if actor.local => db.agents(),
            "grant" | "web_login" if actor.local => db.grant(req, op == "web_login"),
            "revoke" if actor.local => {
                let id = as_id(&req["id"])?;
                db.revoke(id)?;
                for s in &mut self.sessions {
                    s.revoke(id);
                }
                Ok(json!({"id":id,"revoked":true}))
            }
            "memory" | "remember" => {
                let id = as_id(&req["host_id"])?;
                ensure!(actor.can_host(id), "FORBIDDEN");
                db.host(id)?;
                if op == "remember" {
                    ensure!(actor.write, "FORBIDDEN");
                    if let Some(session) = req.get("session_id") {
                        let key = as_id(session)?;
                        ensure!(
                            self.sessions
                                .iter()
                                .any(|s| s.id == key && s.host == id && s.can_view(actor)),
                            "FORBIDDEN"
                        );
                    }
                    db.remember(actor, req)
                } else {
                    db.notes(id, actor)
                }
            }
            "approve_memory" if actor.owner => db.approve(as_id(&req["id"])?, &actor.id),
            "events" if actor.local => db.events(),
            "lock" if actor.local => {
                self.catalog.keys.remove(as_id(&req["host_id"])?);
                Ok(json!({"locked":true}))
            }
            "forget_host" if actor.local => {
                let id = as_id(&req["host_id"])?;
                ensure!(
                    !self.sessions.iter().any(|s| s.host == id && !s.ended()),
                    "HOST_BUSY"
                );
                db.delete(id)?;
                self.catalog.keys.remove(id);
                self.sessions.retain(|s| s.host != id);
                Ok(json!({"forgotten":true}))
            }
            "demo" if actor.owner => {
                self.sessions.retain(|s| !s.is_demo());
                self.add(Session::demo(ms), actor)
            }
            "dismiss" if actor.owner => {
                let id = as_id(&req["session_id"])?;
                ensure!(
                    self.sessions
                        .iter()
                        .any(|s| s.id == id && (s.ended() || s.is_demo())),
                    "HOST_BUSY"
                );
                self.sessions.retain(|s| s.id != id);
                Ok(json!({"dismissed":true}))
            }
            "session" | "input" | "resize" | "takeover" | "claim" | "observe" | "accept"
            | "heartbeat" | "close" | "handoff" | "share" | "unshare" | "private" => {
                let id = as_id(&req["session_id"])?;
                let s = self
                    .sessions
                    .iter_mut()
                    .find(|s| s.id == id && s.can_view(actor))
                    .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
                if op == "session" {
                    return Ok(s.info(actor));
                }
                let acting;
                let actor = if let Some(role) = req.get("demo_as") {
                    ensure!(s.is_demo() && actor.owner && role == "codex", "FORBIDDEN");
                    acting = Actor::lab("codex");
                    &acting
                } else {
                    actor
                };
                if matches!(op, "handoff" | "share") {
                    let to = as_id(&req["to"])?;
                    if s.is_demo() {
                        ensure!(to == "codex" || to == "owner", "RECIPIENT_DENIED");
                    } else {
                        db.recipient(to, &s.host, op == "handoff")?;
                    }
                }
                s.act(actor, req, op, ms).await
            }
            _ => bail!("FORBIDDEN"),
        }
    }
}

fn effect(op: &str) -> bool {
    !matches!(
        op,
        "whoami"
            | "status"
            | "prepare"
            | "hosts"
            | "probe"
            | "observe"
            | "memory"
            | "events"
            | "agents"
            | "sessions"
            | "session"
            | "tasks"
            | "heartbeat"
            | "operation"
            | "peer_info"
            | "file_list"
            | "file_read"
    )
}

pub fn agent_request(
    state: &Shared,
    token: String,
    request: Value,
    clock: Instant,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + '_>> {
    // Type erasure keeps the async TLS callback independent of local peer operations.
    let e = Envelope {
        token,
        request,
        worker_token: String::new(),
        web: true,
    };
    Box::pin(async move {
        dispatch(state, e, clock, true)
            .await
            .unwrap_or_else(safe_error)
    })
}
pub async fn process(state: &Shared, e: Envelope, clock: Instant) -> Result<Value> {
    dispatch(state, e, clock, false).await
}
async fn dispatch(state: &Shared, e: Envelope, clock: Instant, from_peer: bool) -> Result<Value> {
    let req = &e.request;
    let op = as_id(&req["op"])?;
    let mut w = state.lock().await;
    let actor = w.catalog.store.authenticate(&e.token, e.web, req)?;
    ensure!(!w.stopping, "WORKSPACE_BUSY");
    ensure!(!from_peer || (!actor.owner && !actor.local), "FORBIDDEN");
    let peer = op.starts_with("peer_");
    if peer {
        ensure!(actor.local && !from_peer, "FORBIDDEN");
        ensure!(!w.demo, "DEMO_ONLY");
    }
    // The target Worker authorizes and executes the inner request. Polling a
    // remote terminal must not journal every read on the viewing device.
    let remote_read = op == "peer_rpc"
        && req["request"]["op"]
            .as_str()
            .is_some_and(|inner| !effect(inner));
    let id = if effect(op) && !remote_read {
        Some(as_id(&req["request_id"])?)
    } else {
        None
    };
    if let Some(id) = id {
        if let Some(status) = w.catalog.store.reserve(&actor.id, id, req)? {
            if let Some((_, _, value)) = w
                .receipts
                .iter()
                .rev()
                .find(|(who, key, _)| who == &actor.id && key == id)
            {
                if value["ok"] == true {
                    if let Some(sid) = value["data"]["session_id"]
                        .as_str()
                        .or(req["session_id"].as_str())
                    {
                        ensure!(
                            w.sessions.iter().any(|s| s.id == sid && s.can_view(&actor)),
                            "FORBIDDEN"
                        );
                    }
                    if let Some(host) = req["host_id"].as_str() {
                        ensure!(actor.can_host(host), "FORBIDDEN");
                        w.catalog.store.host(host)?;
                    }
                }
                return Ok(value.clone());
            }
            bail!(status);
        }
    }
    // Drop the database mutex before DNS, SSH handshake, remote exec or key derivation.
    let result = if peer
        || matches!(
            op,
            "probe" | "open" | "exec" | "add_host" | "unlock" | "file_list" | "file_read" | "file_write"
        )
    {
        w.in_flight += 1;
        drop(w);
        let value = if peer {
            crate::peer::handle(state, &actor, req, op, clock).await
        } else {
            outside(state, &actor, &e, op, clock).await
        };
        w = state.lock().await;
        w.in_flight -= 1;
        value
    } else {
        w.local(&actor, req, op, now(clock)).await
    };
    let reply = match result {
        Ok(v) => ok(v),
        Err(e) => safe_error(e),
    };
    if let Some(id) = id {
        w.complete(&actor, op, req, id, &reply)?;
    }
    Ok(reply)
}

async fn outside(
    state: &Shared,
    actor: &Actor,
    e: &Envelope,
    op: &str,
    clock: Instant,
) -> Result<Value> {
    let req = &e.request;
    ensure!(
        actor.local || matches!(op, "open" | "exec" | "file_list" | "file_read" | "file_write"),
        "FORBIDDEN"
    );
    ensure!(!state.lock().await.demo, "DEMO_ONLY");
    match op {
        "probe" => {
            let (host, port) = catalog::endpoint(req)?;
            let fingerprint = nyoru_ssh::probe(host, port).await.map_err(ssh_failure)?;
            Ok(json!({"fingerprint":fingerprint}))
        }
        "add_host" => {
            let mut host = Host::from_request(req)?;
            let mut cred = catalog::credential(req)?;
            let mut sealed = None;
            if let Some(pass) = req["vault_passphrase"].as_str().filter(|s| !s.is_empty()) {
                let (c, b) = catalog::seal(cred, Zeroizing::new(pass.to_owned())).await?;
                cred = c;
                sealed = Some(b);
                host.protected = true;
            }
            let mut w = state.lock().await;
            w.catalog.store.insert(&host, sealed)?;
            w.catalog.keys.insert(host.id.clone(), cred);
            Ok(host.public(actor, true))
        }
        "unlock" => {
            let id = as_id(&req["host_id"])?;
            let host = state.lock().await.catalog.store.host(id)?;
            let cred = if host.protected {
                let bytes = state.lock().await.catalog.store.sealed(id)?;
                catalog::unlock(
                    bytes,
                    Zeroizing::new(text_field(req, "vault_passphrase", 1024)?.to_owned()),
                )
                .await?
            } else {
                catalog::credential(req)?
            };
            let mut w = state.lock().await;
            w.catalog.store.host(id)?;
            w.catalog.keys.insert(id.to_string(), cred);
            Ok(host.public(actor, true))
        }
        "open" | "exec" => {
            let id = as_id(&req["host_id"])?;
            let config = state.lock().await.catalog.config(actor, req)?;
            if op == "exec" {
                let cmd = text_field(req, "command", 65536)?;
                let result = nyoru_ssh::exec(config, cmd).await.map_err(|e| {
                    if e.is::<nyoru_ssh::BeforeExec>() {
                        ssh_failure(e)
                    } else {
                        anyhow::anyhow!("RESULT_UNKNOWN")
                    }
                })?;
                state
                    .lock()
                    .await
                    .catalog
                    .store
                    .authenticate(&e.token, e.web, req)?;
                return Ok(
                    json!({"stdout":result.stdout,"stderr":result.stderr,"exit_code":result.exit_code}),
                );
            }
            let (cols, rows) = (config.cols, config.rows);
            let shell = nyoru_ssh::connect(config).await.map_err(ssh_failure)?;
            let mut w = state.lock().await;
            w.catalog.store.authenticate(&e.token, e.web, req)?;
            let host = w.catalog.store.host(id)?;
            w.add(
                Session::live(shell, &host, actor, cols, rows, now(clock)),
                actor,
            )
        }
        "file_list" | "file_read" | "file_write" => {
            let config = state.lock().await.catalog.config(actor, req)?;
            let path = text_field(req, "path", 4096)?;
            let value = match op {
                "file_list" => {
                    let entries = nyoru_ssh::file_list(config, path)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"entries": entries
                        .iter()
                        .map(|e| json!({"name":e.name, "size":e.size, "is_dir":e.is_dir}))
                        .collect::<Vec<_>>()})
                }
                "file_read" => {
                    let max = req["max_bytes"].as_u64().unwrap_or(1024 * 1024).min(16 * 1024 * 1024);
                    let (data, version) = nyoru_ssh::file_read(config, path, max)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"data": BASE64.encode(&data), "size": data.len(), "version": version})
                }
                _ => {
                    let raw = text_field(req, "data", 1_500_000)?;
                    let bytes = BASE64.decode(raw).map_err(|_| anyhow::anyhow!("INVALID_ARGUMENT"))?;
                    ensure!(bytes.len() <= 1024 * 1024, "INVALID_ARGUMENT");
                    let overwrite = req["overwrite"].as_bool().unwrap_or(false);
                    // Some(expected_version) refuses with SFTP_CONFLICT when the
                    // file changed since that version; None writes unconditionally.
                    let expected = req["expected_version"].as_str();
                    nyoru_ssh::file_write(config, path, &bytes, overwrite, expected)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"path": path, "size": bytes.len()})
                }
            };
            // The mutex was dropped for the whole network operation. Re-check the
            // actor before reporting, exactly like exec.
            state
                .lock()
                .await
                .catalog
                .store
                .authenticate(&e.token, e.web, req)?;
            Ok(value)
        }
        _ => bail!("UNKNOWN_OPERATION"),
    }
}

/// Pre-submit failures keep the exec classification. A definitive remote
/// answer keeps its SFTP code; anything else is unknown after a write.
fn file_failure(op: &str, e: anyhow::Error) -> anyhow::Error {
    if e.is::<nyoru_ssh::BeforeSftp>() {
        return ssh_failure(e);
    }
    let s = e.to_string();
    if s.len() <= 42 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        anyhow::anyhow!(s)
    } else if op == "file_write" {
        anyhow::anyhow!("RESULT_UNKNOWN")
    } else {
        anyhow::anyhow!("SSH_FAILED")
    }
}

impl Workspace {
    fn complete(
        &mut self,
        actor: &Actor,
        op: &str,
        req: &Value,
        id: &str,
        reply: &Value,
    ) -> Result<()> {
        self.catalog.store.finish(&actor.id, id, reply)?;
        if reply["ok"] == true && !matches!(op, "input" | "resize") {
            let target = req["session_id"]
                .as_str()
                .or(req["host_id"].as_str())
                .or(reply["data"]["id"].as_str())
                .or(reply["data"]["session_id"].as_str())
                .unwrap_or_default();
            self.catalog.store.audit(&actor.id, op, target)?;
        }
        if matches!(op, "input" | "resize" | "remember" | "open" | "file_write") {
            while self.receipts.len() >= 512 {
                self.receipts.pop_front();
            }
            self.receipts
                .push_back((actor.id.clone(), id.into(), reply.clone()));
        }
        Ok(())
    }
}
