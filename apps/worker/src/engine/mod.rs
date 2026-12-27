use crate::{
    Actor, Credentials, as_id,
    catalog::{self, Catalog, Host},
    invalid, safe_error,
    session::Session,
    snippets::Snippets,
    store::{Approval, Store, TransferRecord},
    text_field,
};
use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use nyoru_protocol::{Envelope, create_private, ok};
use ring::signature::{KeyPair, VerificationAlgorithm};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;
use zeroize::Zeroizing;

mod approvals;
mod circle;
pub(crate) use circle::circle_request;
mod backup;
mod connection;
mod dispatch;
mod import;
mod resources;
mod monitor;
pub use monitor::run_monitor;
mod ssh_keys;
mod transfer;

use approvals::*;
use backup::*;
#[cfg(feature = "mesh-fixture")]
pub use dispatch::agent_request;
pub use dispatch::process;
use dispatch::*;
use import::*;
use resources::*;
use transfer::*;

pub type Shared = Arc<Mutex<Workspace>>;
pub struct Workspace {
    pub catalog: Catalog,
    pub snippets: Snippets,
    #[cfg(feature = "mesh-fixture")]
    pub peers: crate::peer::Peers,
    pub circle: crate::circle::Circle,
    pub device: Arc<Device>,
    probes: HashMap<String, monitor::Probe>,
    stopping: bool,
    in_flight: usize,
    sessions: Vec<Session>,
    receipts: VecDeque<(String, String, Value)>,
    connections: VecDeque<connection::ConnectionLog>,
    /// 录像（Q41/Q12）与设备密钥同根：NYORU_HOME/recordings。
    pub(crate) home: PathBuf,
    /// 活动中的本地端口转发（Worker 重启后由档案恢复则不自动重建，
    /// live=false 由 UI 展示，用户可手动删除）。
    forwards: Vec<ForwardEntry>,
    /// 活动中的反向端口转发（-R）。与 forwards 同口径：重启后档案在、
    /// 服务端监听失效，live=false 由 UI 展示。
    reverse_forwards: Vec<ForwardEntry>,
    /// 活动中的 SOCKS5 动态端口转发（-D）。
    dynamic_forwards: Vec<ForwardEntry>,
    /// 等待 keyboard-interactive（2FA/OTP）应答的半认证 SSH 会话。
    pending_auth: HashMap<String, (Instant, Host, nyoru_ssh::PendingAuth, bool)>,
    /// Resumable file transfers. The remote upload is held in a unique
    /// temporary path until the final hash and version checks pass.
    transfers: HashMap<String, FileTransfer>,
    /// Persistent SFTP connection pool keyed by host_id (supports jump chains).
    pub(crate) sftp_pool: Arc<SftpPool>,
}
/// 单条转发：后台 pump 任务 + 停止开关。删除时先 stop 后回收任务。
struct ForwardEntry {
    id: String,
    host_id: String,
    task: tokio::task::JoinHandle<()>,
    stop: oneshot::Sender<()>,
}

const TRANSFER_LIMIT: u64 = 512 * 1024 * 1024;
const TRANSFER_CHUNK_LIMIT: usize = 512 * 1024;

#[derive(Clone)]
struct FileTransfer {
    committing: bool,
    host_id: String,
    path: String,
    temp_path: Option<String>,
    upload: bool,
    size: u64,
    version: Option<String>,
    overwrite: bool,
    expected_sha256: Option<String>,
    ranges: Vec<(u64, u64)>,
    /// Serialize remote I/O for one transfer. The workspace lock is released
    /// during SSH calls, so this gate prevents two first chunks, finish and
    /// cancel from racing on the same temporary path.
    gate: Arc<Mutex<()>>,
}

impl FileTransfer {
    fn record(&self, id: &str) -> TransferRecord {
        TransferRecord {
            id: id.to_owned(),
            committing: self.committing,
            host_id: self.host_id.clone(),
            path: self.path.clone(),
            temp_path: self.temp_path.clone(),
            upload: self.upload,
            size: self.size,
            version: self.version.clone(),
            overwrite: self.overwrite,
            expected_sha256: self.expected_sha256.clone(),
            ranges: self.ranges.clone(),
        }
    }

    fn from_record(record: &TransferRecord) -> Result<Self> {
        ensure!(
            record.id.len() == 32
                && record
                    .id
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "INVALID_ARGUMENT"
        );
        as_id(&json!(record.host_id))?;
        ensure!((1..=4096).contains(&record.path.len()), "INVALID_ARGUMENT");
        ensure!(record.size <= TRANSFER_LIMIT, "FILE_TOO_LARGE");
        checked_path(&record.path)?;
        if let Some(version) = &record.version {
            ensure!(
                !version.is_empty() && version.len() <= 128,
                "INVALID_ARGUMENT"
            );
        }
        if let Some(hash) = &record.expected_sha256 {
            ensure!(
                hash.len() == 64
                    && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    && *hash == hash.to_ascii_lowercase(),
                "INVALID_ARGUMENT"
            );
        }
        if record.upload {
            let temp = record.temp_path.as_deref().ok_or_else(invalid)?;
            ensure!(
                temp == transfer_temp_path(&record.path, &record.id),
                "INVALID_ARGUMENT"
            );
        } else {
            ensure!(
                record.temp_path.is_none()
                    && !record.overwrite
                    && !record.committing
                    && record.version.is_some(),
                "INVALID_ARGUMENT"
            );
        }
        let mut previous = None;
        for (start, end) in &record.ranges {
            ensure!(*start < *end && *end <= record.size, "INVALID_ARGUMENT");
            ensure!(
                previous.is_none_or(|prev| *start > prev),
                "INVALID_ARGUMENT"
            );
            previous = Some(*end);
        }
        Ok(Self {
            committing: record.committing,
            host_id: record.host_id.clone(),
            path: record.path.clone(),
            temp_path: record.temp_path.clone(),
            upload: record.upload,
            size: record.size,
            version: record.version.clone(),
            overwrite: record.overwrite,
            expected_sha256: record.expected_sha256.clone(),
            ranges: record.ranges.clone(),
            gate: Arc::new(Mutex::new(())),
        })
    }
}

fn now(clock: Instant) -> u64 {
    clock.elapsed().as_millis() as u64
}

/// 逐项审批模式（approve 授权档）下入队的执行面写操作；读操作与会话
/// 控制（takeover/claim/handoff 等）按现有规则直接执行。
const APPROVAL_OPS: &[&str] = &[
    "input",
    "exec",
    "remember",
    "open",
    "close",
    "set_host_tags",
    "set_host_group",
    "file_write",
    "file_mkdir",
    "file_rename",
    "file_delete",
    "file_upload",
    "file_transfer_start",
    "file_transfer_chunk",
    "file_transfer_finish",
    "file_transfer_cancel",
    "branch",
];
/// 待审批项默认有效期（秒）。
const APPROVAL_TTL: u64 = 300;
/// 全量已知 op 清单（Q43 扩展边界）：extension_add 校验 allowed_ops 时用，
/// 与本文件及 peer.rs 的分发面一一对应；未知 op 拒绝 INVALID_ARGUMENT。
const KNOWN_OPS: &[&str] = &[
    // 状态与只读
    "whoami",
    "status",
    "prepare",
    "hosts",
    "sessions",
    "tasks",
    "session",
    "operation",
    "events",
    "memory",
    "remember",
    "connection_log",
    // 终端与会话
    "open",
    "quick_open",
    "auth_respond",
    "exec",
    "input",
    "resize",
    "takeover",
    "claim",
    "observe",
    "tail",
    "search",
    "wait",
    "accept",
    "heartbeat",
    "close",
    "handoff",
    "share",
    "unshare",
    "private",
    "branch",
    "resources",
    // 远程文件
    "file_list",
    "file_read",
    "file_write",
    "file_mkdir",
    "file_rename",
    "file_delete",
    "file_upload",
    "file_download",
    "file_transfer_start",
    "file_transfer_chunk",
    "file_transfer_status",
    "file_transfer_finish",
    "file_transfer_cancel",
    // 主机与连接
    "probe",
    "add_host",
    "edit_host",
    "unlock",
    "lock",
    "set_host_group",
    "set_host_tags",
    "set_host_jump",
    "forget_host",
    "import_scan",
    "import_commit",
    "system_ssh_scan",
    "system_known_hosts",
    "ssh_key_list",
    "ssh_key_generate",
    "ssh_key_import",
    "ssh_key_rename",
    "ssh_key_delete",
    // 身份与授权
    "agents",
    "grant",
    "web_login",
    "revoke",
    "approve_memory",
    // 恢复、片段、录像、转发、提醒、审批
    "snippet_list",
    "snippet_save",
    "snippet_delete",
    "dismiss",
    "shutdown",
    "recording_list",
    "recording_read",
    "recording_delete",
    "recording_start",
    "forward_add",
    "forward_list",
    "forward_remove",
    "forward_restore",
    "reverse_add",
    "reverse_list",
    "reverse_remove",
    "dynamic_forward_add",
    "dynamic_forward_list",
    "dynamic_forward_remove",
    "reminder_list",
    "reminder_save",
    "reminder_delete",
    "approval_list",
    "approval_decide",
    // 扩展管理面
    "extension_add",
    "extension_list",
    "extension_enable",
    "extension_remove",
    // 独立加密备份（Q64）：本机 owner 专属面
    "backup_export",
    "backup_restore",
    "backup_config_get",
    "backup_config_set",
];

/// 网络操作后的复核凭据：直连请求重验令牌，审批执行重验授权指纹。
enum Reauth<'a> {
    Live { token: &'a str, web: bool },
    Circle { id: &'a str },
    Approval { agent: &'a str, fp: &'a str },
}

/// 复核工作区锁持有期间的授权状态，丢弃网络操作期间发生的变化。
fn recheck(db: &Store, reauth: &Reauth<'_>, req: &Value) -> Result<()> {
    match reauth {
        Reauth::Circle { id } => db.check_circle_member(id)?,
        Reauth::Live { token, web } => {
            db.authenticate(token, *web, req)?;
        }
        Reauth::Approval { agent, fp } => {
            ensure!(
                db.grant_fingerprint(agent)?.as_deref() == Some(*fp),
                "APPROVAL_STALE"
            );
        }
    }
    Ok(())
}

fn ssh_failure(e: anyhow::Error) -> anyhow::Error {
    let m = e.root_cause().to_string();
    anyhow::anyhow!(if m.contains("需要有效的 SHA256 主机指纹") {
        // 导入后尚未 pin 指纹，与"指纹不一致"是两种不同的现场。
        "FINGERPRINT_UNSET"
    } else if m.contains("指纹不匹配") || m.contains("指纹不一致") {
        "FINGERPRINT_CHANGED"
    } else if m == "SSH_CERTIFICATE_INVALID" {
        "SSH_CERTIFICATE_INVALID"
    } else if m.contains("私钥") {
        "SSH_KEY_INVALID"
    } else if m.contains("ssh-agent") {
        "SSH_AGENT_FAILED"
    } else if m.contains("超时") {
        "SSH_TIMEOUT"
    } else if m.contains("认证") || m.contains("身份") {
        "SSH_AUTH"
    } else {
        "SSH_FAILED"
    })
}

/// 设备身份：runtime 首次启动持久生成的 Ed25519 密钥；id 为公钥指纹，
/// 不可伪造、跨重启稳定，作为联合恢复（Q52/Q63）的设备标识。
pub struct Device {
    pub id: String,
    key: ring::signature::Ed25519KeyPair,
}

impl Device {
    pub fn open(home: &Path) -> Result<Self> {
        let path = home.join("device.key");
        let pkcs8 = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                let rng = ring::rand::SystemRandom::new();
                let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng)
                    .map_err(|_| anyhow!("SERVICE_ERROR"))?;
                let pkcs8 = pkcs8.as_ref().to_vec();
                create_private(&path, &pkcs8)?;
                pkcs8
            }
        };
        let key = ring::signature::Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|_| anyhow!("SERVICE_ERROR"))?;
        Ok(Self {
            id: format!("{:x}", Sha256::digest(key.public_key().as_ref())),
            key,
        })
    }
    pub(crate) fn public(&self) -> String {
        BASE64.encode(self.key.public_key().as_ref())
    }
    pub(crate) fn sign(&self, message: &str) -> String {
        BASE64.encode(self.key.sign(message.as_bytes()).as_ref())
    }
}

/// 验证设备证明：公钥指纹须与声称的设备标识一致，签名须匹配消息。
pub(crate) fn verify_proof(device: &str, key: &str, signature: &str, message: &str) -> bool {
    let (Some(key), Some(signature)) = (BASE64.decode(key).ok(), BASE64.decode(signature).ok())
    else {
        return false;
    };
    if format!("{:x}", Sha256::digest(&key)) != device {
        return false;
    }
    use ring::signature::ED25519;
    ED25519
        .verify(
            key.as_slice().into(),
            message.as_bytes().into(),
            signature.as_slice().into(),
        )
        .is_ok()
}

/// 设备标识：64 位小写十六进制（公钥指纹）。
#[cfg(feature = "mesh-fixture")]
pub(crate) fn device_id(value: &Value) -> Result<&str> {
    let id = value.as_str().ok_or_else(crate::invalid)?;
    ensure!(
        id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "INVALID_ARGUMENT"
    );
    Ok(id)
}

/// 恢复设备名单解析为 id 列表；条目为 {id,label} 形态。
#[cfg(feature = "mesh-fixture")]
pub(crate) fn cohort(devices: &Value) -> Result<Vec<String>> {
    devices
        .as_array()
        .ok_or_else(crate::invalid)?
        .iter()
        .map(|v| Ok(device_id(&v["id"])?.to_owned()))
        .collect()
}

impl Workspace {
    pub fn new(
        store: Store,
        snippets: Snippets,
        device: Arc<Device>,
        home: PathBuf,
    ) -> Result<Self> {
        #[cfg(feature = "mesh-fixture")]
        let peer_progress = store.peer_progress();
        let mut transfers = HashMap::new();
        for record in store.transfers()? {
            match FileTransfer::from_record(&record) {
                Ok(transfer) => {
                    transfers.insert(record.id, transfer);
                }
                Err(error) => {
                    // A malformed local row must never produce a path that a
                    // later cancel or finish request can operate on.
                    eprintln!("discarding invalid persisted transfer: {error}");
                    store.transfer_delete(&record.id)?;
                }
            }
        }
        #[cfg(feature = "mesh-fixture")]
        let peers = match store.peer_get()? {
            Some(record) => match crate::peer::Peers::restore(
                &home,
                device.clone(),
                record,
                peer_progress.clone(),
            ) {
                Ok(peers) => peers,
                Err(error) => {
                    eprintln!("discarding invalid persisted pairing: {error}");
                    store.peer_delete()?;
                    crate::peer::clear_persisted(&home)?;
                    crate::peer::Peers::new(peer_progress.clone())
                }
            },
            None => {
                crate::peer::clear_persisted(&home)?;
                crate::peer::Peers::new(peer_progress.clone())
            }
        };
        Ok(Self {
            #[cfg(feature = "mesh-fixture")]
            peers,
            circle: crate::circle::Circle::open(&home, device.clone())?,
            device,
            snippets,
            probes: HashMap::new(),
            stopping: false,
            in_flight: 0,
            catalog: Catalog {
                store,
                keys: HashMap::new(),
            },
            sessions: vec![],
            receipts: VecDeque::new(),
            connections: VecDeque::new(),
            home,
            forwards: vec![],
            reverse_forwards: vec![],
            dynamic_forwards: vec![],
            pending_auth: HashMap::new(),
            transfers,
            sftp_pool: Arc::new(SftpPool::new()),
        })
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
    pub(crate) fn detach_host(&mut self, id: &str) {
        self.probes.remove(id);
        stop_forwards(&mut self.forwards, id);
        stop_forwards(&mut self.reverse_forwards, id);
        stop_forwards(&mut self.dynamic_forwards, id);
        self.catalog.keys.remove(id);
        self.circle.locked.remove(id);
        self.sftp_pool.invalidate();
        self.transfers.retain(|_, transfer| transfer.host_id != id);
        self.pending_auth.retain(|_, (_, host, _, _)| host.id != id);
        // An already running shell stays under the original Worker's control.
        self.sessions.retain(|s| s.host != id || !s.ended());
    }

    fn identity(&self, actor: &Actor) -> Value {
        json!({
            "id": actor.id,
            "instance_id": actor.id,
            "device": self.device.id,
            "owner": actor.owner,
            "role": if actor.owner { "owner" } else if actor.approve { "approve" } else if actor.write { "operate" } else { "observe" },
            "local": actor.local,
            "agent_available": nyoru_ssh::agent_available(),
            "version": env!("CARGO_PKG_VERSION"),
        })
    }
    async fn local(&mut self, actor: &Actor, req: &Value, op: &str, ms: u64) -> Result<Value> {
        self.update(ms);
        let db = &self.catalog.store;
        match op {
            "shutdown" if actor.local => {
                ensure!(
                    self.in_flight == 0 && self.sessions.iter().all(Session::ended),
                    "WORKSPACE_BUSY"
                );
                self.stopping = true;
                Ok(json!({"stopping":true}))
            }
            "whoami" | "status" => Ok(self.identity(actor)),
            "device_status" if actor.owner => Ok(self.circle.overview()),
            "hosts" => self.catalog.list(actor, req),
            "connection_log" if actor.local && actor.owner => self.connection_log(actor, req),
            "ssh_key_list" if actor.local && actor.owner => db.ssh_keys(),
            "ssh_key_rename" if actor.local && actor.owner => {
                let id = as_id(&req["key_id"])?;
                db.rename_ssh_key(id, ssh_keys::key_name(req)?)?;
                Ok(json!({"id": id}))
            }
            "ssh_key_delete" if actor.local && actor.owner => {
                let id = as_id(&req["key_id"])?;
                db.delete_ssh_key(id)?;
                Ok(json!({"id": id}))
            }
            "sessions" | "tasks" => Ok(self.visible(actor)),
            "prepare" => {
                let hosts = self.catalog.list(actor, req)?;
                let ambiguous = hosts.as_array().is_some_and(|list| list.len() > 1);
                let mut sessions = self.visible(actor);
                sessions.as_array_mut().unwrap().retain(|s| {
                    hosts
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|h| h["id"] == s["host_id"])
                });
                let mut data = json!({"hosts":hosts,"sessions":sessions,"ambiguous":ambiguous});
                if ambiguous {
                    data["hint"] = json!(
                        "Multiple hosts matched. Refine the query or choose a host_id before connecting"
                    );
                }
                Ok(data)
            }
            "operation" => db.outcome(&actor.id, as_id(&req["id"])?),
            "agents" if actor.local => db.agents(),
            "grant" | "web_login" if actor.local => db.grant(req, op == "web_login"),
            "monitor_list" if actor.owner => self.monitor_list(false),
            "monitor_refresh" if actor.owner => {
                for probe in self.probes.values_mut() {
                    probe.refresh();
                }
                Ok(json!({"scheduled":true}))
            }
            "monitor_set" if actor.owner => {
                let id = as_id(&req["host_id"])?;
                let enabled = req["enabled"].as_bool().ok_or_else(invalid)?;
                db.set_probe_enabled(id, enabled)?;
                self.probes.remove(id);
                Ok(json!({"enabled":enabled}))
            }
            "public_status_snapshot" if actor.local && actor.owner => self.monitor_list(true),
            "public_status_get" if actor.local && actor.owner => db.public_status_get(),
            "public_status_set" if actor.local && actor.owner => db.public_status_set(req),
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
                    // 服务层记忆只在点名同一服务时随行，其余层按主机聚合返回。
                    let service = match req.get("service") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(as_id(v)?),
                    };
                    db.notes(id, actor, service)
                }
            }
            "approve_memory" if actor.owner => db.approve(as_id(&req["id"])?, &actor.id),
            #[cfg(feature = "mesh-fixture")]
            "recovery_list" | "recovery_set" | "recovery_intake" | "recovery_confirm"
            | "recovery_accept" | "recovery_grant" | "recovery_claim"
                if actor.owner =>
            {
                self.recovery(req, op)
            }
            "events" if actor.local => db.events(),
            "lock" if actor.local => {
                self.circle
                    .locked
                    .insert(as_id(&req["host_id"])?.to_owned());
                self.probes.remove(as_id(&req["host_id"])?);
                self.catalog.keys.remove(as_id(&req["host_id"])?);
                self.sftp_pool.invalidate();
                Ok(json!({"locked":true}))
            }
            // 标签与分组：持有写权限且已授权该主机的实例都可以维护。
            // 分组同时决定 group 层记忆的可见性；不传或 null 清除分组。
            "set_host_group" | "set_host_tags" => {
                let id = as_id(&req["host_id"])?;
                ensure!(actor.can_host(id), "FORBIDDEN");
                ensure!(actor.write, "FORBIDDEN");
                db.host(id)?;
                if op == "set_host_group" {
                    let group = match req.get("group") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(catalog::group_name(v)?),
                    };
                    db.set_group(id, group)
                } else {
                    let tags = catalog::tags_list(req.get("tags").unwrap_or(&Value::Null))?;
                    db.set_tags(id, &tags)
                }
            }
            // 跳板链编辑：覆盖式写入，环/自指/缺失成员在校验时拒绝。
            "set_host_jump" if actor.owner => {
                let id = as_id(&req["host_id"])?;
                let jump = jump_ids(req)?;
                db.host(id)?;
                validate_jump(db, id, &jump)?;
                let out = db.set_jump(id, &jump)?;
                self.sftp_pool.invalidate();
                Ok(out)
            }
            "forget_host" if actor.local => {
                let id = as_id(&req["host_id"])?;
                ensure!(
                    !self.sessions.iter().any(|s| s.host == id && !s.ended()),
                    "HOST_BUSY"
                );
                if db.host(id)?.keychain {
                    nyoru_vault::platform_remove(id)?;
                }
                db.delete(id)?;
                self.detach_host(id);
                Ok(json!({"forgotten":true}))
            }
            "import_scan" if actor.owner => {
                let source = text_field(req, "source", 10)?;
                ensure!(
                    matches!(source, "openssh" | "csv" | "json"),
                    "INVALID_ARGUMENT"
                );
                let content = text_field(req, "content", 1_000_000)?;
                let parsed = match source {
                    "openssh" => parse_openssh(content)?,
                    "csv" => parse_csv(content)?,
                    _ => parse_json(content)?,
                };
                let existing = db.list_hosts()?;
                let entries = parsed
                    .iter()
                    .map(|e| {
                        json!({"hostname":e.hostname,"port":e.port,"user":e.user,"label":e.label,
                            "exists": existing.iter().any(|h| h.host == e.hostname
                                && h.port == e.port && h.username == e.user)})
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"entries":entries}))
            }
            "import_commit" if actor.owner => {
                let list = req["entries"].as_array().ok_or_else(crate::invalid)?;
                ensure!(list.len() <= 1000, "INVALID_ARGUMENT");
                // 跳过已在主机列表或本次批量中的重复项，其余与 add_host 走同一入库函数。
                let mut seen: HashSet<(String, u16, String)> = db
                    .list_hosts()?
                    .into_iter()
                    .map(|h| (h.host, h.port, h.username))
                    .collect();
                let mut pending = vec![];
                for (i, item) in list.iter().enumerate() {
                    let line = i + 1;
                    let hostname =
                        import_hostname(item["hostname"].as_str().unwrap_or(""), line)?.to_owned();
                    let port = match item.get("port").filter(|v| !v.is_null()) {
                        None => 22,
                        Some(v) => v
                            .as_u64()
                            .filter(|p| (1..=65535).contains(p))
                            .map(|p| p as u16)
                            .ok_or_else(crate::invalid)?,
                    };
                    let user = import_text(item["user"].as_str(), 128, line)?;
                    let label = import_text(item["label"].as_str(), 96, line)?;
                    if !seen.insert((hostname.clone(), port, user.clone())) {
                        continue;
                    }
                    let host = Host {
                        id: Uuid::new_v4().simple().to_string(),
                        name: if label.is_empty() {
                            hostname.clone()
                        } else {
                            label.clone()
                        },
                        host: hostname,
                        port,
                        username: user,
                        fingerprint: String::new(),
                        tags: String::new(),
                        protected: false,
                        keychain: false,
                        group: None,
                        jump: vec![],
                    };
                    pending.push(host);
                }
                db.import_hosts(&pending)?;
                let added: Vec<_> = pending.into_iter().map(|host| host.id).collect();
                Ok(json!({"added":added}))
            }
            // 命令片段是 owner 的全工作区功能，不入 Agent 面，CLI/MCP 不透出。
            "snippet_list" if actor.owner => Ok(json!({"snippets": self.snippets.list()?})),
            "snippet_save" if actor.owner => self.snippets.save(req),
            "snippet_delete" if actor.owner => {
                let id = as_id(&req["id"])?;
                self.snippets.delete(id)?;
                Ok(json!({"deleted":true}))
            }
            "dismiss" if actor.owner => {
                let id = as_id(&req["session_id"])?;
                ensure!(
                    self.sessions.iter().any(|s| s.id == id && s.ended()),
                    "HOST_BUSY"
                );
                self.sessions.retain(|s| s.id != id);
                Ok(json!({"dismissed":true}))
            }
            "session" | "input" | "resize" | "takeover" | "claim" | "observe" | "tail"
            | "search" | "accept" | "heartbeat" | "close" | "handoff" | "share" | "unshare"
            | "private" => {
                let id = as_id(&req["session_id"])?;
                let s = self
                    .sessions
                    .iter_mut()
                    .find(|s| s.id == id && s.can_view(actor))
                    .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
                if op == "session" {
                    return Ok(s.info(actor));
                }
                if matches!(op, "handoff" | "share") {
                    let to = as_id(&req["to"])?;
                    db.recipient(to, &s.host, op == "handoff")?;
                }
                s.act(actor, req, op, ms).await
            }
            // 会话录像（Q41/Q12）：owner-only 的读/管理面；只录输出帧，
            // 输入从不落盘，forget_host/dismiss 也不删录像。
            "recording_list" | "recording_read" | "recording_delete" | "recording_start"
                if actor.owner =>
            {
                let home = self.home.clone();
                match op {
                    "recording_list" => {
                        let mut list = Vec::new();
                        if let Ok(entries) = std::fs::read_dir(home.join("recordings")) {
                            for entry in entries.flatten() {
                                let Ok(text) =
                                    std::fs::read_to_string(entry.path().join("meta.json"))
                                else {
                                    continue;
                                };
                                let Ok(meta) = serde_json::from_str::<Value>(&text) else {
                                    continue;
                                };
                                list.push(meta);
                            }
                        }
                        // 录制中的会话尚未落盘 meta，用实时 meta 一并列出。
                        for s in self.sessions.iter().filter(|s| s.is_recording()) {
                            list.push(s.recording_meta());
                        }
                        // 最新在前：按 started 降序。
                        list.sort_by_key(|m| std::cmp::Reverse(m["started"].as_u64().unwrap_or(0)));
                        Ok(json!({"recordings": list}))
                    }
                    "recording_read" => {
                        use std::io::BufRead;
                        let id = as_id(&req["session_id"])?;
                        let dir = home.join("recordings").join(id);
                        // 先读落盘 meta；录制中（未停录）则回退到会话实时 meta。
                        let meta = std::fs::read_to_string(dir.join("meta.json"))
                            .ok()
                            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                            .or_else(|| {
                                self.sessions
                                    .iter()
                                    .find(|s| s.id == id && s.is_recording())
                                    .map(|s| s.recording_meta())
                            })
                            .ok_or_else(|| anyhow!("NOT_FOUND"))?;
                        let after = req["after_seq"].as_u64().unwrap_or(0);
                        let file = std::fs::File::open(dir.join("frames.jsonl"))
                            .map_err(|_| anyhow!("NOT_FOUND"))?;
                        let mut frames = Vec::new();
                        let mut last_seq = after;
                        for line in std::io::BufReader::new(file).lines() {
                            let Ok(line) = line else { break };
                            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                                continue;
                            };
                            if frames.len() < 500
                                && frame["seq"].as_u64().is_some_and(|s| s > after)
                            {
                                last_seq = frame["seq"].as_u64().unwrap_or(last_seq);
                                frames.push(frame);
                            }
                        }
                        Ok(json!({"meta": meta, "frames": frames, "last_seq": last_seq}))
                    }
                    "recording_delete" => {
                        let id = as_id(&req["session_id"])?;
                        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
                            s.stop_recording("deleted");
                        }
                        let dir = home.join("recordings").join(id);
                        if dir.is_dir() {
                            std::fs::remove_dir_all(&dir).map_err(|_| anyhow!("SERVICE_ERROR"))?;
                        }
                        Ok(json!({"deleted": true}))
                    }
                    _ => {
                        let id = as_id(&req["session_id"])?;
                        let s = self
                            .sessions
                            .iter_mut()
                            .find(|s| s.id == id && s.can_view(actor))
                            .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
                        s.start_recording(&home)?;
                        Ok(s.info(actor))
                    }
                }
            }
            // 端口转发管理面：仅 owner。live 以内存中的活动条目为准，
            // 档案仍在但 Worker 重启后未重建的条目显示 live=false。
            "forward_list" if actor.owner => {
                let id = as_id(&req["host_id"])?;
                db.host(id)?;
                let live: HashSet<&str> = self.forwards.iter().map(|f| f.id.as_str()).collect();
                let forwards: Vec<Value> = db
                    .forward_list(id)?
                    .into_iter()
                    .map(|(fid, host, port, listen)| {
                        json!({
                            "id":fid,
                            "listen_port":listen,
                            "target_host":host,
                            "target_port":port,
                            "live":live.contains(fid.as_str()),
                        })
                    })
                    .collect();
                Ok(json!({"forwards":forwards}))
            }
            "forward_remove" if actor.owner => {
                let id = as_id(&req["id"])?;
                let mut removed = remove_forward(&mut self.forwards, id);
                removed |= db.forward_delete(id)?;
                ensure!(removed, "NOT_FOUND");
                Ok(json!({"removed":true}))
            }
            // 反向端口转发管理面（-R）：仅 owner，口径同 forward_list。
            // host_id 缺省时列出全部主机；live 以内存活动条目为准。
            "reverse_list" if actor.owner => {
                let host_id = match req["host_id"].as_str() {
                    Some(_) => Some(as_id(&req["host_id"])?),
                    None => None,
                };
                if let Some(id) = host_id {
                    db.host(id)?;
                }
                let live: HashSet<&str> = self
                    .reverse_forwards
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect();
                let items: Vec<Value> = db
                    .reverse_forward_list(host_id)?
                    .into_iter()
                    .map(|(rid, host, remote, local, created)| {
                        let is_live = live.contains(rid.as_str());
                        json!({
                            "id": rid,
                            "host_id": host,
                            "remote_port": remote,
                            "local_port": local,
                            "created": created,
                            "live": is_live,
                        })
                    })
                    .collect();
                Ok(json!({"items": items}))
            }
            "system_ssh_scan" if actor.owner && actor.local => {
                let config = nyoru_ssh::local_ssh::read_system_config()?;
                let known = nyoru_ssh::local_ssh::read_known_hosts().unwrap_or_default();
                let entries: Vec<Value> = config
                    .into_iter()
                    .map(|e| {
                        let fps = nyoru_ssh::local_ssh::match_known_host_fingerprints(
                            &known,
                            &e.hostname,
                            e.port,
                        );
                        json!({
                            "alias": e.alias,
                            "hostname": e.hostname,
                            "port": e.port,
                            "user": e.user,
                            "identity_files": e.identity_files,
                            "proxy_jump": e.proxy_jump,
                            "has_proxy_command": e.has_proxy_command,
                            "source": e.source,
                            "known_fingerprints": fps,
                        })
                    })
                    .collect();
                Ok(json!({
                    "entries": entries,
                    "known_hosts_count": known.len(),
                    "agent_available": nyoru_ssh::agent_available(),
                }))
            }
            "system_known_hosts" if actor.owner && actor.local => {
                let (host, port) = catalog::endpoint(req)?;
                let fps = nyoru_ssh::local_ssh::lookup_known_host_fingerprints(host, port);
                Ok(json!({"fingerprints": fps}))
            }
            "dynamic_forward_list" if actor.owner => {
                let host_id = match req["host_id"].as_str() {
                    Some(_) => Some(as_id(&req["host_id"])?),
                    None => None,
                };
                if let Some(id) = host_id {
                    db.host(id)?;
                }
                let live: HashSet<&str> = self
                    .dynamic_forwards
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect();
                let items: Vec<Value> = db
                    .dynamic_forward_list(host_id)?
                    .into_iter()
                    .map(|(did, host, listen, created)| {
                        json!({
                            "id": did,
                            "host_id": host,
                            "listen_port": listen,
                            "created": created,
                            "live": live.contains(did.as_str()),
                        })
                    })
                    .collect();
                Ok(json!({"items": items}))
            }
            "dynamic_forward_remove" if actor.owner => {
                let id = as_id(&req["id"])?;
                let mut removed = remove_forward(&mut self.dynamic_forwards, id);
                removed |= db.dynamic_forward_delete(id)?;
                ensure!(removed, "NOT_FOUND");
                Ok(json!({"removed": true}))
            }
            "reverse_remove" if actor.owner => {
                let id = as_id(&req["id"])?;
                let mut removed = remove_forward(&mut self.reverse_forwards, id);
                removed |= db.reverse_forward_delete(id)?;
                ensure!(removed, "NOT_FOUND");
                Ok(json!({"removed":true}))
            }
            // 到期提醒（里程碑三）：owner 专属的凭据/续费等到期事项。
            // reminder_save/reminder_delete 是写操作，走 request_id 收据；
            // reminder_list 是 owner-only 读操作，observe 面直接 FORBIDDEN。
            "reminder_list" if actor.owner => Ok(json!({"reminders": db.reminder_list()?})),
            "reminder_save" if actor.owner => {
                let host_id = as_id(&req["host_id"])?;
                db.host(host_id)?;
                let title = text_field(req, "title", 200)?;
                let note = match req["note"].as_str() {
                    None | Some("") => None,
                    Some(s) => {
                        ensure!(s.len() <= 2000, "INVALID_ARGUMENT");
                        Some(s)
                    }
                };
                let due = req["due"].as_u64().ok_or_else(invalid)?;
                Ok(json!({"id": db.reminder_save(host_id, title, note, due)?}))
            }
            "reminder_delete" if actor.owner => {
                let id = as_id(&req["id"])?;
                ensure!(db.reminder_delete(id)?, "NOT_FOUND");
                Ok(json!({"deleted":true}))
            }
            // ── Q64 备份配置：owner+local 专属。浏览器 owner 面 local=false，
            // 在这里结构性拒绝；last_* 运行结果由 nyorud 定时器经 record 记入。
            "backup_config_get" if actor.owner && actor.local => db.backup_config(),
            "backup_config_set" if actor.owner && actor.local => {
                let enabled = match req.get("enabled") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(b)) => Some(*b),
                    _ => bail!("INVALID_ARGUMENT"),
                };
                let dir = match req.get("dir") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => {
                        ensure!(s.len() <= 4096, "INVALID_ARGUMENT");
                        Some(s.as_str())
                    }
                    _ => bail!("INVALID_ARGUMENT"),
                };
                let interval = match req.get("interval_hours") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_u64().ok_or_else(invalid)?),
                };
                let keep = match req.get("keep") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_u64().ok_or_else(invalid)?),
                };
                let record = match req.get("record") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        let result = as_id(&v["result"])?;
                        let path = match v["path"].as_str() {
                            None | Some("") => None,
                            Some(p) => {
                                ensure!(p.len() <= 4096, "INVALID_ARGUMENT");
                                Some(p)
                            }
                        };
                        Some((result, path))
                    }
                };
                db.backup_config_set(enabled, dir, interval, keep, record)
            }
            // 扩展管理面（Q43）：owner-only。扩展是带固定 op 边界的外部程序
            // 身份，token 复用 agents 的 verifier 机制；执行期边界在 dispatch
            // 入口处按 extensions 表逐请求校验。
            "extension_list" if actor.owner => db.extension_list(),
            "extension_add" if actor.owner => {
                let name = text_field(req, "name", 80)?;
                let entries = req["allowed_ops"].as_array().ok_or_else(invalid)?;
                ensure!(
                    !entries.is_empty() && entries.len() <= 64,
                    "INVALID_ARGUMENT"
                );
                let mut ops: Vec<String> = Vec::new();
                for v in entries {
                    let op = as_id(v)?;
                    ensure!(KNOWN_OPS.contains(&op), "INVALID_ARGUMENT");
                    ensure!(!ops.iter().any(|o| o == op), "INVALID_ARGUMENT");
                    ops.push(op.to_owned());
                }
                db.extension_add(name, &ops)
            }
            "extension_enable" if actor.owner => {
                let id = as_id(&req["id"])?;
                let enabled = req["enabled"].as_bool().ok_or_else(invalid)?;
                db.extension_set(id, enabled)?;
                Ok(json!({"id":id,"enabled":enabled}))
            }
            "extension_remove" if actor.owner => {
                let id = as_id(&req["id"])?;
                db.extension_remove(id)?;
                Ok(json!({"id":id,"removed":true}))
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
            | "tail"
            | "search"
            | "wait"
            | "memory"
            | "events"
            | "agents"
            | "sessions"
            | "session"
            | "tasks"
            | "heartbeat"
            | "operation"
            | "peer_info"
            | "device_status"
            | "circle_info"
            | "circle_prepare"
            | "circle_bin"
            | "circle_preferences_get"
            | "circle_rules"
            | "file_list"
            | "file_read"
            | "file_download"
            | "file_transfer_status"
            | "import_scan"
            | "snippet_list"
            | "resources"
            | "monitor_list"
            | "public_status_snapshot"
            | "public_status_get"
            | "approval_list"
            | "approval_decide"
            | "recovery_list"
            | "forward_list"
            | "reverse_list"
            | "dynamic_forward_list"
            | "system_ssh_scan"
            | "system_known_hosts"
            | "ssh_key_list"
            | "connection_log"
            | "reminder_list"
            | "extension_list"
            | "recording_list"
            | "recording_read"
            | "backup_config_get"
    )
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
        if matches!(
            op,
            "input"
                | "resize"
                | "remember"
                | "open"
                | "file_write"
                | "file_mkdir"
                | "file_rename"
                | "file_delete"
                | "file_upload"
                | "branch"
        ) {
            while self.receipts.len() >= 512 {
                self.receipts.pop_front();
            }
            self.receipts
                .push_back((actor.id.clone(), id.into(), reply.clone()));
        }
        Ok(())
    }

    /// 逐项审批模式下执行面写操作入队：快照绑定操作、参数、目标与授权指纹。
    /// 资格预检与执行面同源，越权请求直接拒绝，不产生审批项。
    fn enqueue(&mut self, actor: &Actor, req: &Value, op: &str, id: &str) -> Result<Value> {
        let host = if req["host_id"].is_null() {
            None
        } else {
            Some(as_id(&req["host_id"])?)
        };
        let session = if req["session_id"].is_null() {
            None
        } else {
            Some(as_id(&req["session_id"])?)
        };
        match op {
            "input" => {
                let sid = session.ok_or_else(crate::invalid)?;
                ensure!(
                    self.sessions
                        .iter()
                        .any(|s| s.id == sid && s.can_view(actor)),
                    "FORBIDDEN"
                );
            }
            "open" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                self.catalog.store.host(hid)?;
            }
            "close" => {
                let sid = session.ok_or_else(crate::invalid)?;
                ensure!(
                    self.sessions
                        .iter()
                        .any(|s| s.id == sid && s.can_view(actor)),
                    "FORBIDDEN"
                );
                req["epoch"].as_u64().ok_or_else(crate::invalid)?;
            }
            "set_host_tags" | "set_host_group" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                ensure!(actor.write, "FORBIDDEN");
                self.catalog.store.host(hid)?;
                if op == "set_host_group" {
                    if let Some(value) = req.get("group")
                        && !value.is_null()
                    {
                        catalog::group_name(value)?;
                    }
                } else {
                    catalog::tags_list(req.get("tags").unwrap_or(&Value::Null))?;
                }
            }
            "file_transfer_start" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                self.catalog.store.host(hid)?;
                text_field(req, "path", 4096)?;
                ensure!(
                    matches!(req["direction"].as_str(), Some("upload" | "download")),
                    "INVALID_ARGUMENT"
                );
                req["size"].as_u64().ok_or_else(crate::invalid)?;
            }
            "file_transfer_chunk" | "file_transfer_finish" | "file_transfer_cancel" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                self.catalog.store.host(hid)?;
                as_id(&req["transfer_id"])?;
            }
            "exec" | "file_write" | "file_mkdir" | "file_rename" | "file_delete"
            | "file_upload" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                self.catalog.store.host(hid)?;
                if op == "file_write" {
                    let raw = text_field(req, "data", 1_500_000)?;
                    ensure!(
                        BASE64
                            .decode(raw)
                            .map_or(false, |bytes| bytes.len() <= 1024 * 1024),
                        "INVALID_ARGUMENT"
                    );
                }
                if op == "file_upload" {
                    let raw = text_field(req, "content_b64", 3_000_000)?;
                    ensure!(
                        BASE64
                            .decode(raw)
                            .map_or(false, |bytes| bytes.len() <= 2 * 1024 * 1024),
                        "INVALID_ARGUMENT"
                    );
                }
                if op == "file_rename" {
                    text_field(req, "to", 4096)?;
                }
            }
            "remember" => {
                let hid = host.ok_or_else(crate::invalid)?;
                ensure!(actor.can_host(hid), "FORBIDDEN");
                self.catalog.store.host(hid)?;
                if let Some(sid) = session {
                    ensure!(
                        self.sessions
                            .iter()
                            .any(|s| s.id == sid && s.host == hid && s.can_view(actor)),
                        "FORBIDDEN"
                    );
                }
            }
            "branch" => {
                let sid = session.ok_or_else(crate::invalid)?;
                ensure!(
                    self.sessions
                        .iter()
                        .any(|s| s.id == sid && s.is_remote() && s.can_view(actor)),
                    "FORBIDDEN"
                );
            }
            _ => bail!("FORBIDDEN"),
        }
        let fp = self
            .catalog
            .store
            .grant_fingerprint(&actor.id)?
            .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
        let expires = crate::unix() + APPROVAL_TTL;
        self.catalog
            .store
            .approval_create(&actor.id, id, op, req, host, session, &fp, expires)?;
        self.catalog
            .store
            .finish(&actor.id, id, &json!({"code": "PENDING"}))?;
        Ok(json!({"pending": true, "request_id": id, "expires": expires}))
    }
}

#[cfg(feature = "mesh-fixture")]
impl Workspace {
    /// 就绪（已配置且指定设备数达到法定人数）的恢复配置。
    fn recovery_ready(&self) -> Result<(String, Value, u64)> {
        let (workspace, devices, required) = self
            .catalog
            .store
            .recovery_config()?
            .ok_or_else(|| anyhow!("RECOVERY_NOT_CONFIGURED"))?;
        ensure!(
            cohort(&devices)?.len() as u64 >= required,
            "RECOVERY_NOT_CONFIGURED"
        );
        Ok((workspace, devices, required))
    }

    /// 联合恢复（Q52/Q63）管理权面：指定设备联合确认，凑足法定人数才授予
    /// 新设备管理身份；确认一律验证 Ed25519 设备身份，不存在可单机离线
    /// 接管的密钥。凭据恢复（主机备份解密）不在本面。未配置不影响其他功能。
    fn recovery(&mut self, req: &Value, op: &str) -> Result<Value> {
        let db = &self.catalog.store;
        match op {
            "recovery_list" => {
                let (workspace, devices, required) = db
                    .recovery_config()?
                    .map_or((Value::Null, Value::Array(Vec::new()), 0), |(w, d, r)| {
                        (json!(w), d, r)
                    });
                Ok(json!({
                    "device": self.device.id,
                    "configured": !workspace.is_null(),
                    "workspace": workspace,
                    "devices": devices,
                    "required": required,
                    "ready": !workspace.is_null()
                        && devices.as_array().is_some_and(|a| a.len() as u64 >= required),
                    "requests": db.recovery_requests()?,
                    "intakes": db.recovery_intakes()?,
                    "managed": db.recovery_claims()?,
                }))
            }
            "recovery_set" => {
                let workspace = match req.get("workspace") {
                    None | Some(Value::Null) => Uuid::new_v4().simple().to_string(),
                    Some(v) => as_id(v)?.to_owned(),
                };
                let entries = req["devices"].as_array().ok_or_else(crate::invalid)?;
                ensure!((2..=8).contains(&entries.len()), "INVALID_ARGUMENT");
                let required = req["required"].as_u64().ok_or_else(crate::invalid)?;
                ensure!(
                    required >= 2 && required <= entries.len() as u64,
                    "INVALID_ARGUMENT"
                );
                let mut devices = Vec::with_capacity(entries.len());
                let mut seen = HashSet::new();
                for entry in entries {
                    let id = device_id(match entry {
                        Value::Object(_) => &entry["id"],
                        _ => entry,
                    })?
                    .to_owned();
                    ensure!(seen.insert(id.clone()), "INVALID_ARGUMENT");
                    let label = entry["label"].as_str();
                    if let Some(label) = label {
                        ensure!(label.len() <= 96, "INVALID_ARGUMENT");
                    }
                    devices.push(json!({"id": id, "label": label}));
                }
                ensure!(
                    devices.iter().any(|d| d["id"] == self.device.id),
                    "RECOVERY_NOT_DESIGNATED"
                );
                let devices = Value::Array(devices);
                db.recovery_config_set(&workspace, &devices, required)?;
                Ok(
                    json!({"workspace":workspace,"devices":devices,"required":required,"ready":true}),
                )
            }
            "recovery_intake" => {
                // 接入设备标识由用户从新设备本地读出后带外录入（1:1 配对
                // 链路下发起方无法同时绑定候选与确认方）；64 位指纹不可伪造。
                let device = device_id(&req["device"])?.to_owned();
                let (workspace, _devices, required) = self.recovery_ready()?;
                let id = Uuid::new_v4().simple().to_string();
                db.recovery_intake_create(&id, &workspace, &device)?;
                Ok(
                    json!({"intake":id,"workspace":workspace,"device":device,"required":required,"confirmed":[],"granted":false}),
                )
            }
            "recovery_confirm" => {
                let intake = as_id(&req["intake"])?;
                let workspace = as_id(&req["workspace"])?;
                let device = device_id(&req["device"])?;
                let (config_ws, devices, required) = self.recovery_ready()?;
                ensure!(workspace == config_ws, "FORBIDDEN");
                let ids = cohort(&devices)?;
                ensure!(
                    ids.iter().any(|id| id == &self.device.id),
                    "RECOVERY_NOT_DESIGNATED"
                );
                let proof = json!({
                    "device": self.device.id,
                    "key": self.device.public(),
                    "signature": self.device.sign(&format!("{workspace}|{intake}|{device}")),
                });
                if let Some((ws, candidate, confirmed, granted)) = db.recovery_intake(intake)? {
                    // 本机发起的接入：owner 在场即本机确认。
                    ensure!(!granted, "RECOVERY_GRANTED");
                    ensure!(ws == workspace && candidate == device, "INVALID_ARGUMENT");
                    let already = confirmed
                        .as_array()
                        .is_some_and(|list| list.iter().any(|p| p["device"] == self.device.id));
                    ensure!(!already, "RECOVERY_DUPLICATE");
                    let confirmed = db.recovery_intake_confirm(intake, &proof)?;
                    Ok(json!({
                        "intake": intake,
                        "workspace": ws,
                        "confirmed": ids_of(&confirmed),
                        "required": required,
                    }))
                } else {
                    // 收到的确认请求（本机为指定确认设备）。
                    let (target, confirmed, _) = db
                        .recovery_request(workspace, intake)?
                        .ok_or_else(|| anyhow!("NOT_FOUND"))?;
                    ensure!(target == device, "INVALID_ARGUMENT");
                    ensure!(!confirmed, "RECOVERY_DUPLICATE");
                    db.recovery_request_confirm(workspace, intake, &proof)?;
                    Ok(json!({"workspace":workspace,"intake":intake,"confirmed":true}))
                }
            }
            "recovery_accept" => {
                let intake = as_id(&req["intake"])?;
                let confirm = req["confirm"].as_object().ok_or_else(crate::invalid)?;
                ensure!(confirm.len() == 3, "INVALID_ARGUMENT");
                let confirmer = device_id(&req["confirm"]["device"])?.to_owned();
                let key = text_field(&req["confirm"], "key", 128)?;
                let signature = text_field(&req["confirm"], "signature", 128)?;
                let (workspace, devices, required) = self.recovery_ready()?;
                let ids = cohort(&devices)?;
                ensure!(ids.contains(&confirmer), "RECOVERY_NOT_DESIGNATED");
                let (ws, candidate, confirmed, granted) = db
                    .recovery_intake(intake)?
                    .ok_or_else(|| anyhow!("NOT_FOUND"))?;
                ensure!(!granted, "RECOVERY_GRANTED");
                ensure!(ws == workspace, "FORBIDDEN");
                let already = confirmed
                    .as_array()
                    .is_some_and(|list| list.iter().any(|p| p["device"] == confirmer));
                ensure!(!already, "RECOVERY_DUPLICATE");
                ensure!(
                    verify_proof(
                        &confirmer,
                        key,
                        signature,
                        &format!("{workspace}|{intake}|{candidate}")
                    ),
                    "FORBIDDEN"
                );
                let confirmed = db.recovery_intake_confirm(intake, &req["confirm"])?;
                Ok(json!({
                    "intake": intake,
                    "workspace": ws,
                    "confirmed": ids_of(&confirmed),
                    "required": required,
                }))
            }
            "recovery_grant" => {
                let intake = as_id(&req["intake"])?;
                let (workspace, devices, required) = self.recovery_ready()?;
                let ids = cohort(&devices)?;
                let (ws, candidate, confirmed, granted) = db
                    .recovery_intake(intake)?
                    .ok_or_else(|| anyhow!("NOT_FOUND"))?;
                ensure!(!granted, "RECOVERY_GRANTED");
                ensure!(ws == workspace, "FORBIDDEN");
                let list = confirmed.as_array().ok_or_else(crate::invalid)?;
                // 撤销优先：确认只对当前名单内设备有效。
                let mut seen = HashSet::new();
                for proof in list {
                    let confirmer = device_id(&proof["device"])?;
                    ensure!(
                        ids.iter().any(|id| id == confirmer),
                        "RECOVERY_NOT_DESIGNATED"
                    );
                    ensure!(seen.insert(confirmer), "RECOVERY_DUPLICATE");
                }
                ensure!(list.len() as u64 >= required, "RECOVERY_QUORUM");
                db.recovery_intake_grant(intake)?;
                let mut grant = json!({
                    "workspace": workspace,
                    "intake": intake,
                    "device": candidate,
                    "devices": devices,
                    "required": required,
                    "confirmers": confirmed,
                    "granted_by": self.device.id,
                    "granted_key": self.device.public(),
                    "granted_at": crate::unix(),
                });
                let signature = self.device.sign(&serde_json::to_string(&grant)?);
                grant["signature"] = json!(signature);
                Ok(json!({"intake":intake,"workspace":workspace,"granted":true,"grant":grant}))
            }
            "recovery_claim" => {
                let grant = &req["grant"];
                ensure!(
                    grant.as_object().is_some_and(|m| m.len() == 10),
                    "INVALID_ARGUMENT"
                );
                let workspace = as_id(&grant["workspace"])?;
                let intake = as_id(&grant["intake"])?;
                let device = device_id(&grant["device"])?;
                // 管理身份只归接入设备本身。
                ensure!(device == self.device.id, "FORBIDDEN");
                let required = grant["required"].as_u64().ok_or_else(crate::invalid)?;
                let ids = cohort(&grant["devices"])?;
                let issuer = device_id(&grant["granted_by"])?;
                ensure!(ids.iter().any(|id| id == issuer), "RECOVERY_NOT_DESIGNATED");
                let granted_key = text_field(grant, "granted_key", 128)?;
                let signature = text_field(grant, "signature", 128)?;
                let confirmers = grant["confirmers"].as_array().ok_or_else(crate::invalid)?;
                // 逐条验证确认证明：设备须在证书名单内且不可重复计入。
                let mut seen = HashSet::new();
                for proof in confirmers {
                    let confirmer = device_id(&proof["device"])?;
                    ensure!(
                        ids.iter().any(|id| id == confirmer),
                        "RECOVERY_NOT_DESIGNATED"
                    );
                    ensure!(seen.insert(confirmer), "RECOVERY_DUPLICATE");
                    ensure!(
                        verify_proof(
                            confirmer,
                            text_field(proof, "key", 128)?,
                            text_field(proof, "signature", 128)?,
                            &format!("{workspace}|{intake}|{device}")
                        ),
                        "FORBIDDEN"
                    );
                }
                ensure!(confirmers.len() as u64 >= required, "RECOVERY_QUORUM");
                let body = json!({
                    "workspace": workspace,
                    "intake": intake,
                    "device": device,
                    "devices": grant["devices"],
                    "required": required,
                    "confirmers": grant["confirmers"],
                    "granted_by": grant["granted_by"],
                    "granted_key": granted_key,
                    "granted_at": grant["granted_at"],
                });
                ensure!(
                    verify_proof(
                        issuer,
                        granted_key,
                        signature,
                        &serde_json::to_string(&body)?
                    ),
                    "FORBIDDEN"
                );
                db.recovery_claim(workspace, intake, device, issuer)?;
                Ok(json!({"workspace":workspace,"intake":intake,"granted":true}))
            }
            _ => bail!("UNKNOWN_OPERATION"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_operations_require_receipts() {
        assert!(effect("backup_config_set"));
        assert!(effect("public_status_set"));
        assert!(effect("monitor_set"));
        assert!(effect("monitor_refresh"));
        assert!(!effect("monitor_list"));
        assert!(!effect("public_status_snapshot"));
        assert!(!effect("public_status_get"));
        assert!(effect("recording_start"));
        assert!(effect("recording_delete"));
        assert!(effect("set_host_tags"));
        assert!(effect("set_host_group"));
        assert!(!effect("backup_config_get"));
        assert!(!effect("recording_read"));
    }

    #[test]
    fn host_tags_normalize_and_reject_invalid_input() {
        assert_eq!(
            catalog::tags_list(&json!(" prod, web ,prod，web ")).unwrap(),
            "prod,web"
        );
        assert_eq!(catalog::tags_list(&json!("")).unwrap(), "");
        assert_eq!(catalog::tags_list(&json!(" , ， ")).unwrap(), "");
        assert!(catalog::tags_list(&json!(7)).is_err());
        assert!(catalog::tags_list(&json!("bad\nline")).is_err());
        let many: Vec<String> = (0..33).map(|i| format!("t{i}")).collect();
        assert!(catalog::tags_list(&json!(many.join(","))).is_err());
        assert!(
            catalog::tags_list(&json!(
                (0..32)
                    .map(|i| format!("t{i}"))
                    .collect::<Vec<_>>()
                    .join(",")
            ))
            .is_ok()
        );
        assert!(catalog::tags_list(&json!("x".repeat(49))).is_err());
    }

    #[test]
    fn backup_entry_uses_host_and_credential_contracts() {
        let valid = json!({
            "id": "host-1",
            "name": "test",
            "host": "db.example.com",
            "port": 22,
            "username": "operator",
            "fingerprint": "SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
            "tags": "edge",
            "group": "生产 环境",
            "jump": [],
            "secret": {"kind": "key", "pem": "PRIVATE KEY", "passphrase": null}
        });
        let (host, _) = backup_entry(&valid).unwrap();
        assert_eq!(host.group.as_deref(), Some("生产 环境"));

        let mut bad_secret = valid.clone();
        bad_secret["secret"]["pem"] = json!("");
        assert!(backup_entry(&bad_secret).is_err());

        let mut bad_host = valid.clone();
        bad_host["host"] = json!("db.example.com:22/invalid");
        assert!(backup_entry(&bad_host).is_err());

        let mut bad_group = valid;
        bad_group["group"] = json!("生产\n环境");
        assert!(backup_entry(&bad_group).is_err());
    }

    #[test]
    fn backup_write_does_not_overwrite_same_second() {
        let dir = std::env::temp_dir().join(format!("nyoru-backup-test-{}", Uuid::new_v4()));
        let first = backup_write(dir.to_str().unwrap(), b"first", 1_700_000_000).unwrap();
        let second = backup_write(dir.to_str().unwrap(), b"second", 1_700_000_000).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }
}
