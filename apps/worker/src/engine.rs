use crate::{
    Actor, Credentials, as_id, invalid,
    catalog::{self, Catalog, Host},
    safe_error,
    session::Session,
    snippets::Snippets,
    store::{Approval, Store, TransferRecord},
    text_field,
};
use anyhow::{Result, anyhow, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use ring::signature::{KeyPair, VerificationAlgorithm};
use nyoru_protocol::{Envelope, create_private, ok};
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

pub type Shared = Arc<Mutex<Workspace>>;
pub struct Workspace {
    pub catalog: Catalog,
    pub snippets: Snippets,
    pub peers: crate::peer::Peers,
    pub device: Arc<Device>,
    stopping: bool,
    in_flight: usize,
    sessions: Vec<Session>,
    demo: bool,
    receipts: VecDeque<(String, String, Value)>,
    /// 录像（Q41/Q12）与设备密钥同根：NYORU_HOME/recordings。
    home: PathBuf,
    /// 活动中的本地端口转发（Worker 重启后由档案恢复则不自动重建，
    /// live=false 由 UI 展示，用户可手动删除）。
    forwards: Vec<ForwardEntry>,
    /// 活动中的反向端口转发（-R）。与 forwards 同口径：重启后档案在、
    /// 服务端监听失效，live=false 由 UI 展示。
    reverse_forwards: Vec<ForwardEntry>,
    /// Resumable file transfers. The remote upload is held in a unique
    /// temporary path until the final hash and version checks pass.
    transfers: HashMap<String, FileTransfer>,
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
            record.id.len() == 32 && record.id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "INVALID_ARGUMENT"
        );
        as_id(&json!(record.host_id))?;
        ensure!((1..=4096).contains(&record.path.len()), "INVALID_ARGUMENT");
        ensure!(record.size <= TRANSFER_LIMIT, "FILE_TOO_LARGE");
        checked_path(&record.path)?;
        if let Some(version) = &record.version {
            ensure!(!version.is_empty() && version.len() <= 128, "INVALID_ARGUMENT");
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
            ensure!(record.temp_path.is_none() && !record.overwrite && !record.committing
                && record.version.is_some(), "INVALID_ARGUMENT");
        }
        let mut previous = None;
        for (start, end) in &record.ranges {
            ensure!(*start < *end && *end <= record.size, "INVALID_ARGUMENT");
            ensure!(previous.is_none_or(|prev| *start > prev), "INVALID_ARGUMENT");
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
    "file_write",
    "file_mkdir",
    "file_rename",
    "file_delete",
    "file_upload",
    "branch",
];
/// 待审批项默认有效期（秒）。
const APPROVAL_TTL: u64 = 300;
/// 全量已知 op 清单（Q43 扩展边界）：extension_add 校验 allowed_ops 时用，
/// 与本文件及 peer.rs 的分发面一一对应；未知 op 拒绝 INVALID_ARGUMENT。
const KNOWN_OPS: &[&str] = &[
    // 状态与只读
    "whoami", "status", "prepare", "hosts", "sessions", "tasks", "session",
    "operation", "events", "memory", "remember",
    // 终端与会话
    "open", "exec", "input", "resize", "takeover", "claim", "observe",
    "accept", "heartbeat", "close", "handoff", "share", "unshare", "private",
    "branch", "local_open", "resources",
    // 远程文件
    "file_list", "file_read", "file_write", "file_mkdir", "file_rename",
    "file_delete", "file_upload", "file_download",
    "file_transfer_start", "file_transfer_chunk", "file_transfer_status",
    "file_transfer_finish", "file_transfer_cancel",
    // 主机与连接
    "probe", "add_host", "unlock", "lock", "set_host_group", "set_host_jump",
    "forget_host", "import_scan", "import_commit",
    // 身份与授权
    "agents", "grant", "web_login", "revoke", "approve_memory",
    // 恢复、片段、演示、录像、转发、提醒、审批
    "recovery_list", "recovery_set", "recovery_intake", "recovery_confirm",
    "recovery_accept", "recovery_grant", "recovery_claim",
    "snippet_list", "snippet_save", "snippet_delete",
    "demo", "dismiss", "shutdown",
    "recording_list", "recording_read", "recording_delete", "recording_start",
    "forward_add", "forward_list", "forward_remove",
    "reverse_add", "reverse_list", "reverse_remove",
    "reminder_list", "reminder_save", "reminder_delete",
    "approval_list", "approval_decide",
    // 设备协同
    "peer_info", "peer_init", "peer_pair", "peer_revoke", "peer_send",
    "peer_exclusive", "peer_listen", "peer_rpc",
    // 扩展管理面
    "extension_add", "extension_list", "extension_enable", "extension_remove",
    // 独立加密备份（Q64）：本机 owner 专属面
    "backup_export", "backup_restore", "backup_config_get", "backup_config_set",
];

/// 网络操作后的复核凭据：直连请求重验令牌，审批执行重验授权指纹。
enum Reauth<'a> {
    Live { token: &'a str, web: bool },
    Approval { agent: &'a str, fp: &'a str },
}

/// 复核工作区锁持有期间的授权状态，丢弃网络操作期间发生的变化。
fn recheck(db: &Store, reauth: &Reauth<'_>, req: &Value) -> Result<()> {
    match reauth {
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
    } else if m.contains("指纹") {
        "FINGERPRINT_CHANGED"
    } else if m.contains("认证") || m.contains("身份") || m.contains("私钥") {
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
pub(crate) fn device_id(value: &Value) -> Result<&str> {
    let id = value.as_str().ok_or_else(crate::invalid)?;
    ensure!(
        id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "INVALID_ARGUMENT"
    );
    Ok(id)
}

/// 恢复设备名单解析为 id 列表；条目为 {id,label} 形态。
pub(crate) fn cohort(devices: &Value) -> Result<Vec<String>> {
    devices
        .as_array()
        .ok_or_else(crate::invalid)?
        .iter()
        .map(|v| Ok(device_id(&v["id"])?.to_owned()))
        .collect()
}

/// 从确认证明列表提取设备标识。
fn ids_of(proofs: &Value) -> Vec<&str> {
    proofs.as_array().map_or(Vec::new(), |list| {
        list.iter()
            .map(|p| p["device"].as_str().unwrap_or_default())
            .collect()
    })
}
/// 一次性采样命令：1 秒窗口读 /proc 与 df，输出固定 key=value 行。结尾注释
/// 是 fixture 识别采样请求的标记。net_rx_kb/net_tx_kb 为窗口内的 KB/s。
const RESOURCES_COMMAND: &str = r#"r1=$(awk '/^cpu /{print $2+$3+$4+$5+$6+$7+$8, $2+$3+$4; exit}' /proc/stat); n1=$(awk 'NR>2{rx+=$2;tx+=$10}END{print rx,tx}' /proc/net/dev); sleep 1; r2=$(awk '/^cpu /{print $2+$3+$4+$5+$6+$7+$8, $2+$3+$4; exit}' /proc/stat); n2=$(awk 'NR>2{rx+=$2;tx+=$10}END{print rx,tx}' /proc/net/dev); awk -v r1="$r1" -v r2="$r2" -v n1="$n1" -v n2="$n2" -v mt=$(awk '/^MemTotal/{print $2}' /proc/meminfo) -v ma=$(awk '/^MemAvailable/{print $2}' /proc/meminfo) -v du=$(df -kP / | awk 'END{print $3}') -v dt=$(df -kP / | awk 'END{print $2}') 'BEGIN{split(r1,a," ");split(r2,b," ");split(n1,c," ");split(n2,d," ");t=b[1]-a[1];cpu=t>0?100*(b[2]-a[2])/t:0;printf "cpu_percent=%.1f mem_used_mb=%.0f mem_total_mb=%.0f disk_used_gb=%.2f disk_total_gb=%.2f net_rx_kb=%.1f net_tx_kb=%.1f\n",cpu,(mt-ma)/1024,mt/1024,du/1048576,dt/1048576,(d[1]-c[1])/1024,(d[2]-c[2])/1024}' # nyoru-resources"#;

// Q34 可选辅助程序：目标机装有 nyoru CLI 时用同一条 exec 通道探测
// `nyoru helper --once`，成功则附加 extended（进程/磁盘明细）；未装、
// 超时或输出不合契约都静默省略，不影响基础采样。
const HELPER_COMMAND: &str = "nyoru helper --once";
const HELPER_TIMEOUT: Duration = Duration::from_secs(2);

/// 解析 helper 的单行 JSON，校验契约后返回 extended 字段；任何缺失或不合
/// 类型的字段都让整个 extended 省略，而不是带半截数据返回。
fn parse_extended(stdout: &str) -> Option<Value> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('{') && l.contains("\"helper\""))?;
    let value: Value = serde_json::from_str(line).ok()?;
    if value["type"].as_str()? != "helper" {
        return None;
    }
    let procs = value["procs"]
        .as_array()?
        .iter()
        .map(|p| {
            Some(json!({
                "pid": p["pid"].as_u64()?,
                "name": p["name"].as_str()?.chars().take(64).collect::<String>(),
                "cpu_percent": p["cpu_percent"].as_f64()?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let disks = value["disks"]
        .as_array()?
        .iter()
        .map(|d| {
            Some(json!({
                "mount": d["mount"].as_str()?.chars().take(128).collect::<String>(),
                "total": d["total"].as_f64()?,
                "free": d["free"].as_f64()?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut procs = procs;
    procs.sort_by(|a, b| {
        b["cpu_percent"]
            .as_f64()
            .partial_cmp(&a["cpu_percent"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    procs.truncate(10);
    Some(json!({"procs": procs, "disks": disks}))
}

/// 从采样输出里挑出固定字段；缺失或不可解析的字段保持 null，不报错。
fn parse_resources(stdout: &str) -> Value {
    let mut out = json!({});
    for key in [
        "cpu_percent",
        "mem_used_mb",
        "mem_total_mb",
        "disk_used_gb",
        "disk_total_gb",
        "net_rx_kb",
        "net_tx_kb",
    ] {
        let needle = format!("{key}=");
        let value = stdout.rfind(&needle).and_then(|at| {
            stdout[at + needle.len()..]
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<f64>().ok())
                .filter(|n| n.is_finite())
        });
        out[key] = value.map_or(Value::Null, |n| json!(n));
    }
    out
}

impl Workspace {
    pub fn new(
        store: Store,
        snippets: Snippets,
        demo: bool,
        device: Arc<Device>,
        home: PathBuf,
    ) -> Result<Self> {
        let sessions = if demo { vec![Session::demo(0)] } else { vec![] };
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
        Ok(Self {
            peers: crate::peer::Peers::new(),
            device,
            snippets,
            stopping: false,
            in_flight: 0,
            catalog: Catalog {
                store,
                keys: HashMap::new(),
            },
            sessions,
            demo,
            receipts: VecDeque::new(),
            home,
            forwards: vec![],
            reverse_forwards: vec![],
            transfers,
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
    fn identity(&self, actor: &Actor) -> Value {
        json!({"id":actor.id,"instance_id":actor.id,"owner":actor.owner,"role":if actor.owner{"owner"}else if actor.approve{"approve"}else if actor.write{"operate"}else{"observe"},"local":actor.local,"demo":self.demo,"version":env!("CARGO_PKG_VERSION")})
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
                    // 服务层记忆只在点名同一服务时随行，其余层按主机聚合返回。
                    let service = match req.get("service") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(as_id(v)?),
                    };
                    db.notes(id, actor, service)
                }
            }
            "approve_memory" if actor.owner => db.approve(as_id(&req["id"])?, &actor.id),
            "recovery_list" | "recovery_set" | "recovery_intake" | "recovery_confirm"
            | "recovery_accept" | "recovery_grant" | "recovery_claim"
                if actor.owner => self.recovery(req, op),
            "events" if actor.local => db.events(),
            "lock" if actor.local => {
                self.catalog.keys.remove(as_id(&req["host_id"])?);
                Ok(json!({"locked":true}))
            }
            // 分组仅影响 group 层记忆的可见性；不传或 null 清除分组。
            "set_host_group" if actor.owner => {
                let id = as_id(&req["host_id"])?;
                let group = match req.get("group") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(as_id(v)?),
                };
                db.set_group(id, group)
            }
            // 跳板链编辑：覆盖式写入，环/自指/缺失成员在校验时拒绝。
            "set_host_jump" if actor.owner => {
                let id = as_id(&req["host_id"])?;
                let jump = jump_ids(req)?;
                db.host(id)?;
                validate_jump(db, id, &jump)?;
                db.set_jump(id, &jump)
            }
            "forget_host" if actor.local => {
                let id = as_id(&req["host_id"])?;
                ensure!(
                    !self.sessions.iter().any(|s| s.host == id && !s.ended()),
                    "HOST_BUSY"
                );
                stop_forwards(&mut self.forwards, id);
                stop_forwards(&mut self.reverse_forwards, id);
                if db.host(id)?.keychain {
                    nyoru_vault::platform_remove(id)?;
                }
                db.delete(id)?;
                self.catalog.keys.remove(id);
                self.transfers.retain(|_, transfer| transfer.host_id != id);
                self.sessions.retain(|s| s.host != id);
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
                let mut added = vec![];
                for (i, item) in list.iter().enumerate() {
                    let line = i + 1;
                    let hostname = import_hostname(item["hostname"].as_str().unwrap_or(""), line)?
                        .to_owned();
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
                        name: if label.is_empty() { hostname.clone() } else { label.clone() },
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
                    db.insert(&host, None)?;
                    added.push(host.id.clone());
                }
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
                            std::fs::remove_dir_all(&dir)
                                .map_err(|_| anyhow!("SERVICE_ERROR"))?;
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
                let live: HashSet<&str> = self
                    .forwards
                    .iter()
                    .map(|f| f.id.as_str())
                    .collect();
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
                let live: HashSet<&str> =
                    self.reverse_forwards.iter().map(|f| f.id.as_str()).collect();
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
                ensure!(!entries.is_empty() && entries.len() <= 64, "INVALID_ARGUMENT");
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

/// 按转发 id 停止一条活动条目。pump 收到 stop 后会自行断开 SSH，
/// 不能在这里 abort，否则会跳过它的清理路径。
fn remove_forward(forwards: &mut Vec<ForwardEntry>, id: &str) -> bool {
    if let Some(at) = forwards.iter().position(|f| f.id == id) {
        let entry = forwards.remove(at);
        let _ = entry.stop.send(());
        return true;
    }
    false
}

/// 停掉某主机的全部活动转发（忘记主机时级联调用）。
fn stop_forwards(forwards: &mut Vec<ForwardEntry>, host_id: &str) {
    let mut rest = Vec::new();
    for f in forwards.drain(..) {
        if f.host_id == host_id {
            let _ = f.stop.send(());
        } else {
            rest.push(f);
        }
    }
    *forwards = rest;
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
            | "file_download"
            | "file_transfer_status"
            | "import_scan"
            | "snippet_list"
            | "resources"
            | "approval_list"
            | "approval_decide"
            | "recovery_list"
            | "forward_list"
            | "reverse_list"
            | "reminder_list"
            | "extension_list"
            | "recording_list"
            | "recording_read"
            | "backup_config_get"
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
    // 扩展身份（Q43）：authenticate 后按 id 前缀识别，op 必须落在该扩展
    // 声明的 allowed_ops 边界内且扩展已启用。
    if !actor.owner && !actor.local && actor.id.starts_with("ext-") {
        w.catalog.store.extension_gate(&actor.id, op)?;
    }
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
            // 逐项审批的收据优先：待决重发 pending，已决重放登记结果。
            if let Some(reply) = w.catalog.store.approval_result(&actor.id, id)? {
                return Ok(reply);
            }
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
        // 逐项审批模式：执行面写操作入队待审批，而不是直接执行。
        if actor.approve && APPROVAL_OPS.contains(&op) {
            return Ok(ok(w.enqueue(&actor, req, op, id)?));
        }
    }
    // Drop the database mutex before DNS, SSH handshake, remote exec or key derivation.
    let result = if matches!(op, "approval_list" | "approval_decide") {
        // 审批面只属于 owner，不经收据通道：决定幂等重放。
        ensure!(actor.owner, "FORBIDDEN");
        drop(w);
        let value = approvals(state, &actor, req, op, clock).await;
        w = state.lock().await;
        value
    } else if peer
        || matches!(
        op,
        "probe" | "open" | "exec" | "add_host" | "unlock" | "file_list" | "file_read" | "file_write"
            | "file_mkdir" | "file_rename" | "file_delete" | "file_upload"
            | "file_download" | "file_transfer_start" | "file_transfer_chunk"
            | "file_transfer_status" | "file_transfer_finish" | "file_transfer_cancel"
            | "local_open" | "resources" | "branch" | "forward_add"
            | "reverse_add" | "backup_export" | "backup_restore"
    ) {
        w.in_flight += 1;
        drop(w);
        let value = if peer {
            crate::peer::handle(state, &actor, req, op, clock).await
        } else {
            outside(
                state,
                &actor,
                req,
                op,
                clock,
                &Reauth::Live {
                    token: &e.token,
                    web: e.web,
                },
            )
            .await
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

/// 请求里的 jump 字段：有序 host_id 数组（自目标往前），至多 16 跳。
fn jump_ids(req: &Value) -> Result<Vec<String>> {
    match req.get("jump") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(list)) => {
            ensure!(list.len() <= 16, "INVALID_ARGUMENT");
            list.iter().map(|v| Ok(as_id(v)?.to_owned())).collect()
        }
        _ => bail!("INVALID_ARGUMENT"),
    }
}
/// 连接顺序 = 逆序：jump 存储自目标往前，连接时先拨离本机最近的一跳。
fn jump_connect_order(jump: &[String]) -> Vec<String> {
    jump.iter().rev().cloned().collect()
}
/// 沿某成员自己的跳板链下钻：命中 banned（目标或链上任一成员）即环。
fn jump_visit(
    db: &Store,
    id: &str,
    banned: &HashSet<String>,
    walked: &mut HashSet<String>,
) -> Result<()> {
    for next in db.host(id).map_err(|_| anyhow!("INVALID_ARGUMENT"))?.jump {
        ensure!(!banned.contains(&next), "JUMP_CYCLE");
        if walked.insert(next.clone()) {
            jump_visit(db, &next, banned, walked)?;
        }
    }
    Ok(())
}
/// 跳板链校验：成员必须存在；重复、自指与成员链之间的任何交叉引用
/// 都构成环，拒为 JUMP_CYCLE。target 为目标 id；探测尚未入库的目标时
/// 传主机名——id 与主机名不可能撞车，等价于对目标环闭的哨兵。
fn validate_jump(db: &Store, target: &str, jump: &[String]) -> Result<()> {
    let unique: HashSet<&String> = jump.iter().collect();
    ensure!(unique.len() == jump.len(), "JUMP_CYCLE");
    let banned: HashSet<String> = jump.iter().cloned().chain([target.to_owned()]).collect();
    for id in jump {
        ensure!(id != target, "JUMP_CYCLE");
        let mut walked = HashSet::from([id.clone()]);
        jump_visit(db, id, &banned, &mut walked)?;
    }
    Ok(())
}
async fn outside(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    clock: Instant,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    ensure!(
        actor.local
            || matches!(
                op,
                "open" | "exec" | "file_list" | "file_read" | "file_write"
                    | "file_mkdir" | "file_rename" | "file_delete" | "file_upload"
                    | "file_download" | "file_transfer_start" | "file_transfer_chunk"
                    | "file_transfer_status" | "file_transfer_finish" | "file_transfer_cancel"
                    | "local_open" | "resources" | "branch"
                    | "forward_add"
                    | "reverse_add"
            ),
        "FORBIDDEN"
    );
    ensure!(!state.lock().await.demo, "DEMO_ONLY");
    match op {
        "file_transfer_start"
        | "file_transfer_chunk"
        | "file_transfer_status"
        | "file_transfer_finish"
        | "file_transfer_cancel" => file_transfer(state, actor, req, op, reauth).await,
        // probe：无 jump 直连探测；有 jump 时沿链逐跳探测到目标，
        // 返回目标指纹与实际经过的路径（含跳板与目标）。
        "probe" => {
            let (host, port) = catalog::endpoint(req)?;
            let jump = jump_ids(req)?;
            let fingerprint = if jump.is_empty() {
                nyoru_ssh::probe(host, port).await.map_err(ssh_failure)?
            } else {
                let (hops, path) = {
                    let w = state.lock().await;
                    validate_jump(&w.catalog.store, host, &jump)?;
                    let hops = w.catalog.hops(actor, &jump_connect_order(&jump))?;
                    let mut path: Vec<Value> = vec![];
                    for id in jump_connect_order(&jump) {
                        if let Ok(h) = w.catalog.store.host(id.as_str()) {
                            path.push(json!({"host":h.host,"port":h.port}));
                        }
                    }
                    (hops, path)
                };
                let fp = nyoru_ssh::probe_chain(hops, host, port)
                    .await
                    .map_err(ssh_failure)?;
                let mut full = path;
                full.push(json!({"host":host,"port":port}));
                return Ok(json!({"fingerprint":fp,"path":full}));
            };
            Ok(json!({"fingerprint":fingerprint}))
        }
        "add_host" => {
            let mut host = Host::from_request(req)?;
            ensure!(host.jump.len() <= 16, "INVALID_ARGUMENT");
            let mut cred = catalog::credential(req)?;
            let mut sealed = None;
            let system_keychain = host.keychain;
            ensure!(
                !system_keychain
                    || req["vault_passphrase"].as_str().is_none_or(str::is_empty),
                "INVALID_ARGUMENT"
            );
            if let Some(pass) = req["vault_passphrase"].as_str().filter(|s| !s.is_empty()) {
                let (c, b) = catalog::seal(cred, Zeroizing::new(pass.to_owned())).await?;
                cred = c;
                sealed = Some(b);
                host.protected = true;
                host.keychain = false;
            }
            let mut w = state.lock().await;
            validate_jump(&w.catalog.store, &host.id, &host.jump)?;
            if system_keychain {
                let serialized = Zeroizing::new(serde_json::to_vec(&cred)?);
                nyoru_vault::platform_store(&host.id, &serialized)?;
            }
            if let Err(error) = w.catalog.store.insert(&host, sealed) {
                if system_keychain {
                    let _ = nyoru_vault::platform_remove(&host.id);
                }
                return Err(error);
            }
            w.catalog.keys.insert(host.id.clone(), cred);
            Ok(host.public(actor, true))
        }
        "unlock" => {
            let id = as_id(&req["host_id"])?;
            let mut host = state.lock().await.catalog.store.host(id)?;
            // 导入的主机初始没有指纹：owner 独立核实后可随解锁补写。已
            // pin 的主机只接受相同值，解锁不得成为指纹改写入口。
            if let Some(fp) = req["fingerprint"].as_str().filter(|s| !s.is_empty()) {
                ensure!(
                    fp.starts_with("SHA256:") && fp.len() == 50,
                    "INVALID_ARGUMENT"
                );
                ensure!(
                    host.fingerprint.is_empty() || host.fingerprint == fp,
                    "FINGERPRINT_CHANGED"
                );
                if host.fingerprint.is_empty() {
                    host = state.lock().await.catalog.store.set_fingerprint(id, fp)?;
                }
            }
            let cred = if host.keychain {
                let bytes = nyoru_vault::platform_load(id)?
                    .ok_or_else(|| anyhow!("KEYCHAIN_MISSING"))?;
                let cred: Credentials = serde_json::from_slice(&bytes)
                    .map_err(|_| anyhow!("KEYCHAIN_INVALID"))?;
                catalog::validate_credential(&cred).map_err(|_| anyhow!("KEYCHAIN_INVALID"))?;
                cred
            } else if host.protected {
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
        "local_open" => {
            // 本地会话只属于 owner；不需要 unlock，也不进入 Agent 面。
            ensure!(actor.owner, "FORBIDDEN");
            let shell = req["shell"].as_str().unwrap_or("default");
            let (cols, rows) = crate::session::size(req)?;
            let (pty, title) = crate::local::open(shell, cols, rows).await?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            w.add(
                Session::local(pty, &title, actor, cols, rows, now(clock)),
                actor,
            )
        }
        "open" | "exec" => {
            let id = as_id(&req["host_id"])?;
            // 录像（Q41/Q12）：默认不录，仅 owner 可在 open 时开录。
            let record = req["record"].as_bool().unwrap_or(false);
            ensure!(!record || actor.owner, "FORBIDDEN");
            let chain = state.lock().await.catalog.chain(actor, req)?;
            if op == "exec" {
                let cmd = text_field(req, "command", 65536)?;
                let result = nyoru_ssh::exec_chain(chain, cmd).await.map_err(|e| {
                    if e.is::<nyoru_ssh::BeforeExec>() {
                        ssh_failure(e)
                    } else {
                        anyhow::anyhow!("RESULT_UNKNOWN")
                    }
                })?;
                recheck(&state.lock().await.catalog.store, reauth, req)?;
                return Ok(
                    json!({"stdout":result.stdout,"stderr":result.stderr,"exit_code":result.exit_code}),
                );
            }
            let (cols, rows) = chain
                .last()
                .map(|c| (c.cols, c.rows))
                .unwrap_or((80, 24));
            let shell = nyoru_ssh::connect_chain(chain).await.map_err(ssh_failure)?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let host = w.catalog.store.host(id)?;
            let mut session = Session::live(shell, &host, actor, cols, rows, now(clock));
            if record {
                let home = w.home.clone();
                session.start_recording(&home)?;
            }
            w.add(session, actor)
        }
        // 分支：以父会话当前尺寸在同一主机上另开一条独立 SSH 连接，凭据
        // 沿用主机已解锁凭据；父会话与分支互不影响，血统双向可见。
        "branch" => {
            let sid = as_id(&req["session_id"])?;
            let (host_id, cols, rows) = {
                let w = state.lock().await;
                let s = w
                    .sessions
                    .iter()
                    .find(|s| s.id == sid && s.can_view(actor))
                    .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
                ensure!(actor.write, "FORBIDDEN");
                ensure!(s.is_remote(), "FORBIDDEN");
                ensure!(!s.ended(), "ENDED");
                (s.host.clone(), s.cols, s.rows)
            };
            let chain = state
                .lock()
                .await
                .catalog
                .chain_for(actor, &host_id, cols, rows)?;
            let shell = nyoru_ssh::connect_chain(chain).await.map_err(ssh_failure)?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let host = w.catalog.store.host(&host_id)?;
            let session = Session::branch(shell, &host, actor, cols, rows, now(clock), sid);
            let new_id = session.id.clone();
            if let Some(parent) = w.sessions.iter_mut().find(|p| p.id == sid) {
                parent.children.push(new_id);
            }
            w.add(session, actor)
        }
        // 资源采样是只读操作：单次无 PTY exec，整体失败报 RESOURCES_FAILED。
        "resources" => {
            let chain = state.lock().await.catalog.chain(actor, req)?;
            let result = match nyoru_ssh::exec_chain(chain, RESOURCES_COMMAND).await {
                Ok(result) if result.exit_code == Some(0) => result,
                Ok(_) => bail!("RESOURCES_FAILED"),
                // 采样命令只读可重试，不区分超时与断连。
                Err(e) if e.is::<nyoru_ssh::BeforeExec>() => return Err(ssh_failure(e)),
                Err(_) => bail!("RESOURCES_FAILED"),
            };
            recheck(&state.lock().await.catalog.store, reauth, req)?;
            let mut data = parse_resources(&result.stdout);
            // Q34：辅助程序探测是尽力而为——连接、超时或解析失败都只是
            // 不加 extended，绝不让基础采样失败。
            if let Ok(chain) = state.lock().await.catalog.chain(actor, req) {
                if let Ok(Ok(helper)) = tokio::time::timeout(
                    HELPER_TIMEOUT,
                    nyoru_ssh::exec_chain(chain, HELPER_COMMAND),
                )
                .await
                {
                    if helper.exit_code == Some(0) {
                        if let Some(extended) = parse_extended(&helper.stdout) {
                            data["extended"] = extended;
                        }
                    }
                }
            }
            Ok(data)
        }
        "file_list" | "file_read" | "file_write" | "file_mkdir" | "file_rename" | "file_delete"
        | "file_upload" | "file_download" => {
            let config = state.lock().await.catalog.config(actor, req)?;
            let raw_path = text_field(req, "path", 4096)?;
            // 新增的五个 op 拒绝 ".."、绝对路径与盘符；旧的读写保持原有语义。
            let path = if matches!(
                op,
                "file_mkdir" | "file_rename" | "file_delete" | "file_upload" | "file_download"
            ) {
                checked_path(raw_path)?
            } else {
                raw_path
            };
            let value = match op {
                "file_mkdir" => {
                    nyoru_ssh::file_mkdir(config, path)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"created": true})
                }
                "file_rename" => {
                    let to = checked_path(text_field(req, "to", 4096)?)?;
                    nyoru_ssh::file_rename(config, path, to)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"renamed": true})
                }
                "file_delete" => {
                    nyoru_ssh::file_delete(config, path)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"deleted": true})
                }
                "file_upload" => {
                    let raw = text_field(req, "content_b64", 3_000_000)?;
                    let bytes =
                        BASE64.decode(raw).map_err(|_| anyhow::anyhow!("INVALID_ARGUMENT"))?;
                    ensure!(bytes.len() <= 2 * 1024 * 1024, "INVALID_ARGUMENT");
                    // expected 与 file_write 的版本标记同源：不一致按 SFTP_CONFLICT 拒绝。
                    let expected = req["expected"].as_str();
                    nyoru_ssh::file_write(config, path, &bytes, true, expected)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"written": bytes.len()})
                }
                "file_download" => {
                    let (data, _) = nyoru_ssh::file_read(config, path, 2 * 1024 * 1024)
                        .await
                        .map_err(|e| file_failure(op, e))?;
                    json!({"content_b64": BASE64.encode(&data), "size": data.len()})
                }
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
            recheck(&state.lock().await.catalog.store, reauth, req)?;
            Ok(value)
        }
        // 本地端口转发：owner 专属，占一条专用 SSH 连接（沿跳板链），
        // 监听 127.0.0.1 随机端口，数据双向透传。断开只影响该转发，
        // 不波及终端会话，也不让 worker 崩溃。
        "forward_add" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let target_host = text_field(req, "target_host", 253)?;
            ensure!(is_endpoint(&target_host), "INVALID_ARGUMENT");
            let target_port = req["target_port"].as_u64().unwrap_or(0);
            ensure!(matches!(target_port, 1..=65535), "INVALID_ARGUMENT");
            let chain = state.lock().await.catalog.chain_for(actor, id, 80, 24)?;
            let forwarder = nyoru_ssh::Forwarder::connect(chain)
                .await
                .map_err(ssh_failure)?;
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?;
            let listen_port = listener
                .local_addr()
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?
                .port();
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            if w.forwards.iter().any(|f| f.host_id == id) {
                bail!("LIMIT_REACHED")
            }
            let fid = Uuid::new_v4().simple().to_string();
            w.catalog
                .store
                .forward_insert(&fid, id, &target_host, target_port as u16, listen_port)?;
            let (tx, rx) = oneshot::channel::<()>();
            let shared = Arc::new(forwarder);
            let task = tokio::spawn(pump(
                listener,
                shared,
                target_host.to_owned(),
                target_port as u16,
                rx,
            ));
            w.forwards.push(ForwardEntry {
                id: fid.clone(),
                host_id: id.to_owned(),
                task,
                stop: tx,
            });
            Ok(json!({"id":fid,"listen_port":listen_port}))
        }
        // 反向端口转发（-R）：owner 专属，占一条专用 SSH 连接。请求服务端
        // 监听 remote_port（0 表示由服务端分配），进来的连接转回本机
        // 127.0.0.1:local_port。同一主机同一 remote_port 已有活动监听时拒加。
        "reverse_add" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let remote_port = req["remote_port"].as_u64().unwrap_or(0);
            ensure!(matches!(remote_port, 0..=65535), "INVALID_ARGUMENT");
            let local_port = req["local_port"].as_u64().unwrap_or(0);
            ensure!(matches!(local_port, 1..=65535), "INVALID_ARGUMENT");
            {
                // 指定端口的重复申请在建链前就按 INVALID_ARGUMENT 拒绝；
                // 端口由服务端分配（0）时不会撞库。
                let w = state.lock().await;
                let live: HashSet<String> =
                    w.reverse_forwards.iter().map(|f| f.id.clone()).collect();
                ensure!(
                    remote_port == 0
                        || !w.catalog
                            .store
                            .reverse_forward_list(Some(id))?
                            .iter()
                            .any(|(rid, _, remote, _, _)| {
                                *remote == remote_port as u16 && live.contains(rid)
                            }),
                    "INVALID_ARGUMENT"
                );
            }
            let chain = state.lock().await.catalog.chain_for(actor, id, 80, 24)?;
            let forwarder = nyoru_ssh::Forwarder::connect_reverse(chain, local_port as u16)
                .await
                .map_err(ssh_failure)?;
            let bound = forwarder
                .listen_remote(remote_port as u16)
                .await
                .map_err(|_| anyhow::anyhow!("REVERSE_BIND_FAILED"))?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let live: HashSet<String> =
                w.reverse_forwards.iter().map(|f| f.id.clone()).collect();
            let dup = w
                .catalog
                .store
                .reverse_forward_list(Some(id))?
                .iter()
                .any(|(rid, _, remote, _, _)| *remote == bound && live.contains(rid));
            ensure!(!dup, "INVALID_ARGUMENT");
            let fid = Uuid::new_v4().simple().to_string();
            w.catalog
                .store
                .reverse_forward_insert(&fid, id, bound, local_port as u16)?;
            let (tx, rx) = oneshot::channel::<()>();
            let shared = Arc::new(forwarder);
            // 反向转发没有本地监听循环：后台任务只等 stop 信号断开链路，
            // 服务端回开的通道由 SSH 层 handler 直接转回本机端口。
            let task = tokio::spawn(async move {
                let _ = rx.await;
                shared.disconnect().await;
            });
            w.reverse_forwards.push(ForwardEntry {
                id: fid.clone(),
                host_id: id.to_owned(),
                task,
                stop: tx,
            });
            Ok(json!({"id":fid,"remote_port":bound,"local_port":local_port}))
        }
        // ── Q64 独立加密备份：仅本机 owner（CLI/桌面）。web/agent 面在
        // 入口与 opening 校验双重结构性拒绝。备份口令加密备份文件本身，
        // 与保管口令互相独立。
        "backup_export" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            let passphrase = text_field(req, "passphrase", 1024)?;
            ensure!(passphrase.chars().count() >= 8, "INVALID_ARGUMENT");
            let dir = text_field(req, "dir", 4096)?;
            let keep = match req.get("keep") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let n = v.as_u64().ok_or_else(invalid)?;
                    ensure!((1..=1000).contains(&n), "INVALID_ARGUMENT");
                    Some(n as usize)
                }
            };
            let vault = req["vault_passphrase"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| Zeroizing::new(s.to_owned()));
            // 收集（持锁）：内存已解锁凭据优先；未解锁的密封主机留待锁外
            // 用保管口令临时解出，写完即弃，不做常驻。
            let (mut picked, sealed_hosts, keep) = {
                let w = state.lock().await;
                let keep = keep.unwrap_or(
                    w.catalog.store.backup_config()?["keep"].as_u64().unwrap_or(30) as usize,
                );
                let all = w.catalog.store.list_hosts()?;
                let mut picked: Vec<(Host, Option<crate::Credentials>)> = Vec::new();
                let mut sealed_hosts: Vec<(Host, Vec<u8>)> = Vec::new();
                match req.get("ids") {
                    None | Some(Value::Null) => {
                        for h in all {
                            if let Some(cred) = w.catalog.keys.get(&h.id) {
                                picked.push((h, Some(cred.clone())));
                            } else if h.protected && vault.is_some() {
                                let sealed = w.catalog.store.sealed(&h.id)?;
                                sealed_hosts.push((h, sealed));
                            }
                            // 无凭据可取的主机不出现在备份里。
                        }
                    }
                    Some(Value::Array(ids)) => {
                        ensure!(!ids.is_empty() && ids.len() <= 1000, "INVALID_ARGUMENT");
                        for v in ids {
                            let id = as_id(v)?;
                            let h = all
                                .iter()
                                .find(|h| h.id == id)
                                .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?;
                            if let Some(cred) = w.catalog.keys.get(id) {
                                picked.push((h.clone(), Some(cred.clone())));
                            } else if h.protected && vault.is_some() {
                                sealed_hosts.push((h.clone(), w.catalog.store.sealed(id)?));
                            } else {
                                bail!("CREDENTIAL_REQUIRED");
                            }
                        }
                    }
                    _ => bail!("INVALID_ARGUMENT"),
                }
                (picked, sealed_hosts, keep)
            };
            for (h, bytes) in sealed_hosts {
                let cred = catalog::unlock(bytes, vault.clone().unwrap()).await?;
                picked.push((h, Some(cred)));
            }
            let picked: Vec<(Host, crate::Credentials)> = picked
                .into_iter()
                .filter_map(|(h, c)| c.map(|c| (h, c)))
                .collect();
            let entries: Vec<Value> = picked
                .iter()
                .map(|(h, cred)| {
                    Ok(json!({
                        "id": h.id, "name": h.name, "host": h.host, "port": h.port,
                        "username": h.username, "fingerprint": h.fingerprint,
                        "secret": serde_json::to_value(cred)?,
                        "tags": h.tags, "group": h.group, "jump": h.jump,
                    }))
                })
                .collect::<Result<_>>()?;
            let payload = Zeroizing::new(
                serde_json::to_vec(&json!({
                    "format": "nyoru-backup", "version": 1, "created": wall(), "entries": entries,
                }))?,
            );
            ensure!(payload.len() <= 4 * 1024 * 1024, "LIMIT_REACHED");
            let bytes = backup_seal(&payload, passphrase)?;
            let path = backup_write(dir, &bytes, wall())?;
            // 目录滚动：按文件名（UTC 戳即时序）保留最近 keep 个备份。
            backup_retain(dir, keep);
            Ok(json!({"path": path.to_string_lossy(), "count": picked.len()}))
        }
        // ── Q64 恢复：解密备份并重新入库。条目保留原 id（跳板链按 id
        // 引用）；同名/同 id 条目按 DUPLICATE_ID 拒绝并继续其余；解密失败
        // 统一 BACKUP_DECRYPT。提供保管口令时重新密封，与 add_host 同语义。
        "backup_restore" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            let path = text_field(req, "path", 4096)?;
            let passphrase = text_field(req, "passphrase", 1024)?;
            ensure!(passphrase.chars().count() >= 8, "INVALID_ARGUMENT");
            let file = std::fs::read(path).map_err(|_| anyhow::anyhow!("NOT_FOUND"))?;
            ensure!(file.len() <= 8 * 1024 * 1024, "BACKUP_DECRYPT");
            let payload = backup_open(&file, passphrase)?;
            let payload: Value = serde_json::from_slice(&payload)
                .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
            ensure!(
                payload["format"] == "nyoru-backup"
                    && payload["version"].as_u64() == Some(BACKUP_VERSION as u64),
                "BACKUP_DECRYPT"
            );
            let list = payload["entries"]
                .as_array()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("BACKUP_DECRYPT"))?;
            ensure!(list.len() <= 1000, "INVALID_ARGUMENT");
            let wanted: Option<HashSet<String>> = match req.get("ids") {
                None | Some(Value::Null) => None,
                Some(Value::Array(ids)) => Some(
                    ids.iter()
                        .map(|v| Ok(as_id(v)?.to_owned()))
                        .collect::<Result<_>>()?,
                ),
                _ => bail!("INVALID_ARGUMENT"),
            };
            let vault = match req.get("vault_passphrase") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
                Some(Value::String(_)) => None,
                _ => bail!("INVALID_ARGUMENT"),
            };
            if let Some(pass) = vault {
                ensure!(pass.chars().count() >= 8, "INVALID_ARGUMENT");
            }
            // 自描述文件：任何缺字段/坏值都按文件损坏处理。
            let items: Vec<(Host, crate::Credentials)> = list
                .iter()
                .map(backup_entry)
                .collect::<Result<_>>()?;
            let mut rejected: Vec<Value> = Vec::new();
            let accepted: Vec<(Host, crate::Credentials)> = {
                let w = state.lock().await;
                let hosts = w.catalog.store.list_hosts()?;
                let existing_ids: HashSet<String> =
                    hosts.iter().map(|h| h.id.clone()).collect();
                let existing_names: HashSet<String> =
                    hosts.iter().map(|h| h.name.clone()).collect();
                let batch_ids: HashSet<String> =
                    items.iter().map(|(h, _)| h.id.clone()).collect();
                let mut seen_ids = HashSet::new();
                let mut seen_names = HashSet::new();
                let mut accepted = Vec::new();
                for (h, cred) in items {
                    if wanted.as_ref().is_some_and(|w| !w.contains(&h.id)) {
                        continue;
                    }
                    if existing_ids.contains(&h.id) || !seen_ids.insert(h.id.clone()) {
                        rejected.push(json!({"id":h.id,"error":"DUPLICATE_ID"}));
                        continue;
                    }
                    if existing_names.contains(&h.name) || !seen_names.insert(h.name.clone()) {
                        rejected.push(json!({"id":h.id,"error":"DUPLICATE_ID"}));
                        continue;
                    }
                    if !h
                        .jump
                        .iter()
                        .all(|m| existing_ids.contains(m) || batch_ids.contains(m.as_str()))
                    {
                        rejected.push(json!({"id":h.id,"error":"INVALID_ARGUMENT"}));
                        continue;
                    }
                    accepted.push((h, cred));
                }
                accepted
            };
            // 重新密封（有保管口令时）逐条在锁外完成。
            let mut restored: Vec<(Host, Option<Vec<u8>>, crate::Credentials)> = Vec::new();
            if let Some(pass) = vault {
                for (h, cred) in accepted {
                    let (c, blob) =
                        catalog::seal(cred, Zeroizing::new(pass.to_owned())).await?;
                    restored.push((h, Some(blob), c));
                }
            } else {
                for (h, cred) in accepted {
                    restored.push((h, None, cred));
                }
            }
            let mut ids: Vec<String> = Vec::new();
            let mut jumps: Vec<String> = Vec::new();
            {
                let mut w = state.lock().await;
                for (mut host, blob, cred) in restored {
                    host.protected = blob.is_some();
                    if w.catalog.store.insert(&host, blob).is_err() {
                        // id 预检只放过新 id，这里只剩 forgotten 冲突。
                        rejected.push(json!({"id":host.id,"error":"PEER_CONFLICT"}));
                        continue;
                    }
                    w.catalog.keys.insert(host.id.clone(), cred);
                    if !host.jump.is_empty() {
                        jumps.push(host.id.clone());
                    }
                    ids.push(host.id.clone());
                }
                // 全批入位后统一校验跳板链：跨批环在失败时拆链保留条目。
                for id in &jumps {
                    let h = w.catalog.store.host(id)?;
                    if validate_jump(&w.catalog.store, id, &h.jump).is_err() {
                        w.catalog.store.set_jump(id, &[])?;
                    }
                }
            }
            Ok(json!({"restored": ids, "rejected": rejected}))
        }
        _ => bail!("UNKNOWN_OPERATION"),
    }
}

/// 转发目标主机名校验：与 catalog::endpoint 同口径（域名/IPv4/IPv6，且
/// 不允许从主机名携带端口）。
fn is_endpoint(host: &str) -> bool {
    !host.is_empty()
        && !host.contains('@')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:".contains(c))
}

/// 转发泵：接受本地连接，为每条连接开一个 direct-tcpip 通道双向透传。
/// 任一方向 IO 出错都只断开该连接；监听异常或 stop 信号则整个退出。
async fn pump(
    listener: TcpListener,
    forwarder: Arc<nyoru_ssh::Forwarder>,
    host: String,
    port: u16,
    mut stop: oneshot::Receiver<()>,
) {
    loop {
        let accepted = tokio::select! {
            _ = &mut stop => break,
            a = listener.accept() => a,
        };
        let Ok((mut socket, _)) = accepted else { break };
        let forwarder = forwarder.clone();
        let (host, port) = (host.clone(), port);
        tokio::spawn(async move {
            let Ok(mut remote) = forwarder.open(&host, port).await else {
                return;
            };
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
        });
    }
    forwarder.disconnect().await;
}

async fn file_transfer(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    ensure!(!actor.approve, "FORBIDDEN");
    match op {
        "file_transfer_start" => transfer_start(state, actor, req, reauth).await,
        "file_transfer_chunk" => transfer_chunk(state, actor, req, reauth).await,
        "file_transfer_status" => transfer_status(state, actor, req, reauth).await,
        "file_transfer_finish" => transfer_finish(state, actor, req, reauth).await,
        "file_transfer_cancel" => transfer_cancel(state, actor, req, reauth).await,
        _ => bail!("UNKNOWN_OPERATION"),
    }
}

async fn transfer_start(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let host_id = as_id(&req["host_id"])?;
    let path = checked_path(text_field(req, "path", 4096)?)?.to_owned();
    let direction = text_field(req, "direction", 8)?;
    ensure!(matches!(direction, "upload" | "download"), "INVALID_ARGUMENT");
    let size = req["size"].as_u64().ok_or_else(invalid)?;
    ensure!(size <= TRANSFER_LIMIT, "FILE_TOO_LARGE");
    let expected_version = req["expected_version"].as_str().map(str::to_owned);
    let expected_sha256 = transfer_hash(req, "sha256")?;
    let overwrite = req["overwrite"].as_bool().unwrap_or(false);
    let config = state
        .lock()
        .await
        .catalog
        .config_for(actor, host_id, 80, 24)?;
    let id = Uuid::new_v4().simple().to_string();

    if direction == "upload" {
        let current = nyoru_ssh::file_stat(config, &path)
            .await
            .map_err(|e| file_failure("file_transfer_start", e))?;
        if let Some(expected) = expected_version.as_deref() {
            ensure!(current.as_ref().and_then(|(_, v)| v.as_deref()) == Some(expected), "SFTP_CONFLICT");
        } else if current.is_some() {
            ensure!(overwrite, "SFTP_FILE_EXISTS");
        }
        if size == 0 {
            let config = state
                .lock()
                .await
                .catalog
                .config_for(actor, host_id, 80, 24)?;
            nyoru_ssh::file_write_chunk(
                config,
                &transfer_temp_path(&path, &id),
                0,
                &[],
                None,
            )
            .await
            .map_err(|e| file_failure("file_transfer_start", e))?;
        }
        let transfer = FileTransfer {
            committing: false,
            host_id: host_id.to_owned(),
            path: path.clone(),
            temp_path: Some(transfer_temp_path(&path, &id)),
            upload: true,
            size,
            version: current.and_then(|(_, version)| version),
            overwrite,
            expected_sha256,
            ranges: vec![],
            gate: Arc::new(Mutex::new(())),
        };
        let mut w = state.lock().await;
        recheck(&w.catalog.store, reauth, req)?;
        w.catalog.store.transfer_insert(&transfer.record(&id))?;
        w.transfers.insert(id.clone(), transfer);
        return Ok(json!({
            "transfer_id": id,
            "direction": "upload",
            "size": size,
            "chunk_size": TRANSFER_CHUNK_LIMIT,
        }));
    }

    let Some((remote_size, version)) = nyoru_ssh::file_stat(config, &path)
        .await
        .map_err(|e| file_failure("file_transfer_start", e))?
    else {
        bail!("NOT_FOUND")
    };
    ensure!(remote_size <= TRANSFER_LIMIT, "FILE_TOO_LARGE");
    ensure!(size == remote_size, "SFTP_CONFLICT");
    if let Some(expected) = expected_version.as_deref() {
        ensure!(version.as_deref() == Some(expected), "SFTP_CONFLICT");
    }
    let transfer = FileTransfer {
        committing: false,
        host_id: host_id.to_owned(),
        path,
        temp_path: None,
        upload: false,
        size: remote_size,
        version,
        overwrite: false,
        expected_sha256,
        ranges: vec![],
        gate: Arc::new(Mutex::new(())),
    };
    let mut w = state.lock().await;
    recheck(&w.catalog.store, reauth, req)?;
    w.catalog.store.transfer_insert(&transfer.record(&id))?;
    w.transfers.insert(id.clone(), transfer);
    Ok(json!({
        "transfer_id": id,
        "direction": "download",
        "size": remote_size,
        "version": w.transfers[&id].version,
        "chunk_size": TRANSFER_CHUNK_LIMIT,
    }))
}

async fn transfer_chunk(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let id = as_id(&req["transfer_id"])?;
    let offset = req["offset"].as_u64().ok_or_else(invalid)?;
    let first = transfer_snapshot(state, actor, id).await?;
    let _gate = first.gate.lock().await;
    let snapshot = transfer_snapshot(state, actor, id).await?;
    ensure!(!snapshot.committing, "RESULT_UNKNOWN");
    if snapshot.upload {
        let raw = text_field(req, "data_b64", 800_000)?;
        let data = BASE64.decode(raw).map_err(|_| invalid())?;
        ensure!(!data.is_empty() && data.len() <= TRANSFER_CHUNK_LIMIT, "INVALID_ARGUMENT");
        let end = offset.checked_add(data.len() as u64).ok_or_else(invalid)?;
        ensure!(end <= snapshot.size, "INVALID_ARGUMENT");
        if range_covered(&snapshot.ranges, offset, end) {
            return Ok(transfer_progress(id, &snapshot, true));
        }
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        nyoru_ssh::file_write_chunk(
            config,
            snapshot.temp_path.as_deref().ok_or_else(invalid)?,
            offset,
            &data,
            snapshot.ranges.last().map(|&(_, end)| end),
        )
        .await
        .map_err(|e| file_failure("file_transfer_chunk", e))?;
        let mut w = state.lock().await;
        recheck(&w.catalog.store, reauth, req)?;
        let transfer = confirm_chunk(&mut w, id, offset, end).map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
        return Ok(transfer_progress(id, transfer, false));
    }

    let length = req["length"]
        .as_u64()
        .filter(|n| (1..=(TRANSFER_CHUNK_LIMIT as u64)).contains(n))
        .ok_or_else(invalid)?;
    let end = offset.checked_add(length).ok_or_else(invalid)?;
    ensure!(end <= snapshot.size, "INVALID_ARGUMENT");
    let config = state
        .lock()
        .await
        .catalog
        .config_for(actor, &snapshot.host_id, 80, 24)?;
    let (data, version) = nyoru_ssh::file_read_range(config, &snapshot.path, offset, length)
        .await
        .map_err(|e| file_failure("file_transfer_chunk", e))?;
    ensure!(data.len() as u64 == length, "SFTP_CONFLICT");
    ensure!(version == snapshot.version, "SFTP_CONFLICT");
    let mut w = state.lock().await;
    recheck(&w.catalog.store, reauth, req)?;
    let transfer = confirm_chunk(&mut w, id, offset, end)?;
    Ok(json!({
        "transfer_id": id,
        "offset": offset,
        "size": data.len(),
        "data_b64": BASE64.encode(data),
        "confirmed": transfer.ranges,
        "complete": ranges_complete(&transfer.ranges, transfer.size),
    }))
}

fn confirm_chunk<'a>(w: &'a mut Workspace, id: &str, start: u64, end: u64) -> Result<&'a FileTransfer> {
    let transfer = w.transfers.get_mut(id).ok_or_else(|| anyhow!("NOT_FOUND"))?;
    let mut ranges = transfer.ranges.clone();
    add_range(&mut ranges, start, end);
    w.catalog.store.transfer_update_ranges(id, &ranges)?;
    transfer.ranges = ranges;
    Ok(transfer)
}

async fn transfer_status(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let id = as_id(&req["transfer_id"])?;
    let first = transfer_snapshot(state, actor, id).await?;
    let _gate = first.gate.lock().await;
    let snapshot = transfer_snapshot(state, actor, id).await?;
    let w = state.lock().await;
    recheck(&w.catalog.store, reauth, req)?;
    Ok(transfer_progress(id, &snapshot, false))
}

async fn transfer_finish(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let id = as_id(&req["transfer_id"])?;
    let first = transfer_snapshot(state, actor, id).await?;
    let _gate = first.gate.lock().await;
    let snapshot = transfer_snapshot(state, actor, id).await?;
    ensure!(!snapshot.committing, "RESULT_UNKNOWN");
    ensure!(ranges_complete(&snapshot.ranges, snapshot.size), "TRANSFER_INCOMPLETE");
    let supplied_hash = transfer_hash(req, "sha256")?;
    if let (Some(initial), Some(final_hash)) = (&snapshot.expected_sha256, &supplied_hash) {
        ensure!(initial == final_hash, "TRANSFER_HASH_MISMATCH");
    }
    let expected_hash = snapshot.expected_sha256.as_ref().or(supplied_hash.as_ref())
        .ok_or_else(invalid)?;
    let config = state
        .lock()
        .await
        .catalog
        .config_for(actor, &snapshot.host_id, 80, 24)?;
    let hash_path = snapshot.temp_path.as_deref().unwrap_or(&snapshot.path);
    let (size, digest, _) = nyoru_ssh::file_sha256(config, hash_path, TRANSFER_LIMIT)
        .await
        .map_err(|e| file_failure("file_transfer_finish", e))?;
    ensure!(size == snapshot.size && &digest == expected_hash, "TRANSFER_HASH_MISMATCH");

    if snapshot.upload {
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        let current = nyoru_ssh::file_stat(config, &snapshot.path)
            .await
            .map_err(|e| file_failure("file_transfer_finish", e))?;
        ensure!(
            current.as_ref().and_then(|(_, v)| v.as_deref()) == snapshot.version.as_deref(),
            "SFTP_CONFLICT"
        );
        if current.is_some() {
            ensure!(snapshot.overwrite, "SFTP_FILE_EXISTS");
        }
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        let temp = snapshot.temp_path.as_deref().ok_or_else(invalid)?;
        let backup = format!("{temp}.backup");
        // A crash during either remote rename leaves an uncertain outcome.
        // Record that possibility before allowing any mutation of the target.
        {
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            w.catalog.store.transfer_begin_commit(id)?;
            w.transfers.get_mut(id).ok_or_else(|| anyhow!("NOT_FOUND"))?.committing = true;
        }
        nyoru_ssh::file_promote(config, temp, &snapshot.path, &backup)
            .await
            .map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
    } else {
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        let current = nyoru_ssh::file_stat(config, &snapshot.path)
            .await
            .map_err(|e| file_failure("file_transfer_finish", e))?;
        ensure!(current.as_ref().and_then(|(_, v)| v.as_deref()) == snapshot.version.as_deref(), "SFTP_CONFLICT");
    }
    let mut w = state.lock().await;
    recheck(&w.catalog.store, reauth, req)?;
    w.catalog
        .store
        .transfer_delete(id)
        .map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
    w.transfers.remove(id);
    Ok(json!({"transfer_id":id,"size":snapshot.size,"sha256":expected_hash,"complete":true}))
}

async fn transfer_cancel(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let id = as_id(&req["transfer_id"])?;
    let first = transfer_snapshot(state, actor, id).await?;
    let _gate = first.gate.lock().await;
    let snapshot = transfer_snapshot(state, actor, id).await?;
    if snapshot.upload {
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        match nyoru_ssh::file_delete(config, snapshot.temp_path.as_deref().ok_or_else(invalid)?).await {
            Ok(()) => {}
            Err(error) if error.to_string() == "NOT_FOUND" => {}
            Err(error) => return Err(file_failure("file_transfer_cancel", error)),
        }
    }
    let mut w = state.lock().await;
    recheck(&w.catalog.store, reauth, req)?;
    w.catalog
        .store
        .transfer_delete(id)
        .map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
    w.transfers.remove(id);
    Ok(json!({"transfer_id":id,"cancelled":true}))
}

async fn transfer_snapshot(state: &Shared, actor: &Actor, id: &str) -> Result<FileTransfer> {
    let w = state.lock().await;
    let transfer = w.transfers.get(id).ok_or_else(|| anyhow!("NOT_FOUND"))?;
    ensure!(actor.can_host(&transfer.host_id) && actor.write, "FORBIDDEN");
    Ok(transfer.clone())
}

fn transfer_progress(id: &str, transfer: &FileTransfer, already_confirmed: bool) -> Value {
    json!({
        "transfer_id": id,
        "offset": transfer.ranges.iter().map(|(_, end)| *end).max().unwrap_or(0),
        "size": transfer.size,
        "confirmed": transfer.ranges,
        "complete": !transfer.committing && ranges_complete(&transfer.ranges, transfer.size),
        "result_unknown": transfer.committing,
        "already_confirmed": already_confirmed,
    })
}

fn transfer_hash(req: &Value, field: &str) -> Result<Option<String>> {
    let Some(raw) = req.get(field).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let value = raw.as_str().ok_or_else(invalid)?;
    ensure!(value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()), "INVALID_ARGUMENT");
    Ok(Some(value.to_ascii_lowercase()))
}

fn transfer_temp_path(path: &str, id: &str) -> String {
    path.rsplit_once('/').map_or_else(
        || format!(".nyoru-{id}.part"),
        |(dir, _)| format!("{dir}/.nyoru-{id}.part"),
    )
}

fn range_covered(ranges: &[(u64, u64)], start: u64, end: u64) -> bool {
    ranges.iter().any(|(left, right)| *left <= start && *right >= end)
}

fn add_range(ranges: &mut Vec<(u64, u64)>, start: u64, end: u64) {
    let mut next = vec![];
    let mut start = start;
    let mut end = end;
    for (left, right) in ranges.drain(..) {
        if right < start || left > end {
            next.push((left, right));
        } else {
            start = start.min(left);
            end = end.max(right);
        }
    }
    next.push((start, end));
    next.sort_unstable();
    *ranges = next;
}

fn ranges_complete(ranges: &[(u64, u64)], size: u64) -> bool {
    size == 0 || ranges.iter().any(|(start, end)| *start == 0 && *end >= size)
}

/// 新增文件 op 的路径校验：必须是根内相对路径。拒绝 ".." 路段、
/// 绝对路径（POSIX 与 Windows 盘符），防止把请求映射到主机根的其他位置。
fn checked_path(path: &str) -> Result<&str> {
    ensure!(!path.starts_with('/') && !path.starts_with('\\'), "INVALID_ARGUMENT");
    ensure!(!path.contains('\0'), "INVALID_ARGUMENT");
    let bytes = path.as_bytes();
    let windows_drive = bytes.len() >= 2
        && bytes[1] == b':'
        && (bytes[0].is_ascii_alphabetic() || matches!(bytes[0], b'\\' | b'/'));
    ensure!(!windows_drive, "INVALID_ARGUMENT");
    ensure!(
        !path.split(['/', '\\']).any(|segment| segment == ".."),
        "INVALID_ARGUMENT"
    );
    Ok(path)
}

/// Pre-submit failures keep the exec classification. A definitive remote
/// answer keeps its SFTP code; anything else is unknown after a write.
fn file_failure(op: &str, e: anyhow::Error) -> anyhow::Error {
    if e.is::<nyoru_ssh::BeforeSftp>() {
        return ssh_failure(e);
    }
    let s = e.to_string();
    if op == "file_download" && s == "SFTP_TOO_LARGE" {
        return anyhow::anyhow!("FILE_TOO_LARGE");
    }
    if s.len() <= 42 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        anyhow::anyhow!(s)
    } else if matches!(
        op,
        "file_write" | "file_mkdir" | "file_rename" | "file_delete" | "file_upload"
            | "file_transfer_chunk" | "file_transfer_finish" | "file_transfer_cancel"
    ) {
        anyhow::anyhow!("RESULT_UNKNOWN")
    } else {
        anyhow::anyhow!("SSH_FAILED")
    }
}

/// 导入预览的一条主机记录，字段与 import_scan/import_commit 的线格式一致。
struct Imported {
    hostname: String,
    port: u16,
    user: String,
    label: String,
}

/// 解析失败统一以 IMPORT_PARSE_FAILED 开头，safe_error 只透出原因，不回显内容。
fn parse_failed(detail: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("IMPORT_PARSE_FAILED {detail}")
}

fn import_hostname(raw: &str, line: usize) -> Result<&str> {
    let host = raw.trim();
    if host.is_empty() {
        return Err(parse_failed(format!("第 {line} 行缺少主机名")));
    }
    ensure!(
        host.len() <= 253
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-.:%_".contains(&c)),
        "IMPORT_PARSE_FAILED 第 {line} 行主机名含不支持的字符"
    );
    Ok(host)
}

fn import_port(raw: Option<&str>, line: usize) -> Result<u16> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(22),
        Some(text) => text
            .parse::<u16>()
            .ok()
            .filter(|p| *p >= 1)
            .ok_or_else(|| parse_failed(format!("第 {line} 行端口无效"))),
    }
}

fn import_text(raw: Option<&str>, max: usize, line: usize) -> Result<String> {
    let text = raw.unwrap_or_default().trim();
    ensure!(
        text.len() <= max,
        "IMPORT_PARSE_FAILED 第 {line} 行字段超出长度限制"
    );
    Ok(text.to_owned())
}

/// 解析 OpenSSH config 的 Host 块，取 HostName/Port/User，忽略其他指令。
/// 含通配符的 Host 块（如 Host *）是默认值声明，跳过不生成条目。
fn parse_openssh(content: &str) -> Result<Vec<Imported>> {
    struct Block {
        alias: String,
        hostname: Option<String>,
        port: Option<u16>,
        user: Option<String>,
        wildcard: bool,
    }
    fn finish(block: Block, out: &mut Vec<Imported>) {
        if block.wildcard {
            return;
        }
        let hostname = block
            .hostname
            .unwrap_or_else(|| block.alias.split_whitespace().next().unwrap_or_default().to_owned());
        out.push(Imported {
            hostname,
            port: block.port.unwrap_or(22),
            user: block.user.unwrap_or_default(),
            label: block.alias,
        });
    }
    let mut open: Option<Block> = None;
    let mut out = vec![];
    for (i, raw) in content.lines().enumerate() {
        let line = raw.trim();
        let n = i + 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(keyword) = words.next() else {
            continue;
        };
        let args = line[keyword.len()..].trim();
        match keyword.to_ascii_lowercase().as_str() {
            "host" => {
                if let Some(block) = open.take() {
                    finish(block, &mut out);
                }
                if args.is_empty() {
                    return Err(parse_failed(format!("第 {n} 行 Host 缺少别名")));
                }
                open = Some(Block {
                    alias: args.to_owned(),
                    hostname: None,
                    port: None,
                    user: None,
                    wildcard: args.contains('*') || args.contains('?') || args.contains('!'),
                });
            }
            "hostname" | "port" | "user" => {
                let block = open
                    .as_mut()
                    .ok_or_else(|| parse_failed(format!("第 {n} 行 {keyword} 出现在 Host 块之外")))?;
                match keyword.to_ascii_lowercase().as_str() {
                    "hostname" => {
                        block.hostname = Some(import_hostname(args, n)?.to_owned());
                    }
                    "port" => block.port = Some(import_port(Some(args), n)?),
                    _ => block.user = Some(import_text(Some(args), 128, n)?),
                }
            }
            // Include、IdentityFile 等其余指令不影响导入预览，直接跳过。
            _ => {}
        }
    }
    if let Some(block) = open.take() {
        finish(block, &mut out);
    }
    Ok(out)
}

/// CSV 首行为表头 host,port,user,label，列序按表头名匹配，不按位置。
fn parse_csv(content: &str) -> Result<Vec<Imported>> {
    let mut lines = content
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty());
    let (_, header) = lines
        .next()
        .ok_or_else(|| parse_failed("内容为空，缺少表头"))?;
    let columns: Vec<String> = header
        .split(',')
        .map(|c| c.trim().to_lowercase())
        .collect();
    let index = |name: &str| columns.iter().position(|c| c == name);
    let host_col = index("host")
        .or_else(|| index("hostname"))
        .ok_or_else(|| parse_failed("第 1 行表头缺少 host 列"))?;
    let port_col = index("port");
    let user_col = index("user");
    let label_col = index("label");
    let mut out = vec![];
    for (i, line) in lines {
        let n = i + 1;
        let cells: Vec<&str> = line.split(',').map(|c| c.trim()).collect();
        let cell = |col: Option<usize>| col.and_then(|c| cells.get(c)).copied().unwrap_or("");
        let hostname = import_hostname(cell(Some(host_col)), n)?.to_owned();
        let port = import_port(Some(cell(port_col)), n)?;
        let user = import_text(Some(cell(user_col)), 128, n)?;
        let label = import_text(Some(cell(label_col)), 96, n)?;
        out.push(Imported {
            label: if label.is_empty() { hostname.clone() } else { label },
            hostname,
            port,
            user,
        });
    }
    Ok(out)
}

/// JSON 顶层为主机对象数组，字段 hostname/port/user/label，均可缺省 port 之外。
fn parse_json(content: &str) -> Result<Vec<Imported>> {
    let value: Value = serde_json::from_str(content)
        .map_err(|_| parse_failed("JSON 语法无效，无法解析"))?;
    let array = value
        .as_array()
        .ok_or_else(|| parse_failed("JSON 顶层必须是对象数组"))?;
    let mut out = vec![];
    for (i, item) in array.iter().enumerate() {
        let n = i + 1;
        let object = item
            .as_object()
            .ok_or_else(|| parse_failed(format!("第 {n} 项不是对象")))?;
        let field = |name: &str| object.get(name).and_then(Value::as_str);
        let hostname = import_hostname(
            field("hostname").or_else(|| field("host")).unwrap_or(""),
            n,
        )?
        .to_owned();
        let port = match object.get("port").filter(|v| !v.is_null()) {
            None => 22,
            Some(v) => v
                .as_u64()
                .filter(|p| (1..=65535).contains(p))
                .map(|p| p as u16)
                .ok_or_else(|| parse_failed(format!("第 {n} 项端口无效")))?,
        };
        let user = import_text(field("user"), 128, n)?;
        let label = import_text(field("label"), 96, n)?;
        out.push(Imported {
            label: if label.is_empty() { hostname.clone() } else { label },
            hostname,
            port,
            user,
        });
    }
    Ok(out)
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
            "input" | "resize" | "remember" | "open" | "local_open" | "file_write"
                | "file_mkdir" | "file_rename" | "file_delete" | "file_upload" | "branch"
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
                    self.sessions.iter().any(|s| s.id == sid && s.can_view(actor)),
                    "FORBIDDEN"
                );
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

/// owner 审批面：列出待审批项，或对一项做出批准/拒绝决定。批准在执行前
/// 重验授权指纹与目标，任何失配按 STALE 落账而不执行；拒绝直接落账。
async fn approvals(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    clock: Instant,
) -> Result<Value> {
    let mut w = state.lock().await;
    if op == "approval_list" {
        return Ok(json!({"items": w.catalog.store.approval_list()?}));
    }
    // request_id 这里是 owner 面的复合编号 "agent/request"。
    let id = req["request_id"].as_str().ok_or_else(crate::invalid)?;
    ensure!(
        !id.is_empty() && id.len() <= 200 && id.contains('/'),
        "INVALID_ARGUMENT"
    );
    let decision = text_field(req, "decision", 8)?;
    ensure!(matches!(decision, "approve" | "deny"), "INVALID_ARGUMENT");
    let item = w
        .catalog
        .store
        .approval_fetch(id)?
        .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?;
    // 幂等：已决项直接重放首次决定，不重复执行。
    if item.status != "pending" {
        return decided(&item);
    }
    if item.expires <= crate::unix() {
        let reply = safe_error(anyhow::anyhow!("APPROVAL_EXPIRED"));
        ensure!(
            w.catalog
                .store
                .approval_settle(&item.id, "expired", Some(&reply))?,
            "NOT_FOUND"
        );
        w.catalog.store.finish(&item.agent, &item.request, &reply)?;
        bail!("APPROVAL_EXPIRED");
    }
    if decision == "deny" {
        let reply = safe_error(anyhow::anyhow!("APPROVAL_DENIED"));
        ensure!(
            w.catalog
                .store
                .approval_settle(&item.id, "denied", Some(&reply))?,
            "NOT_FOUND"
        );
        w.catalog.store.finish(&item.agent, &item.request, &reply)?;
        w.catalog.store.audit(&actor.id, "approval_deny", &item.id)?;
        return Ok(json!({"request_id": &item.request, "denied": true}));
    }
    // 占位防并发重复执行：待决才能置为 approved，此后重取得到 RESULT_UNKNOWN。
    ensure!(
        w.catalog.store.approval_settle(&item.id, "approved", None)?,
        "NOT_FOUND"
    );
    // 执行前重验：授权指纹、授权有效性、目标主机与会话。
    let fp = w.catalog.store.grant_fingerprint(&item.agent)?;
    if fp.as_deref() != Some(item.fp.as_str()) {
        return Err(settle_stale(&mut w, &item));
    }
    let agent = match w.catalog.store.agent_actor(&item.agent) {
        Ok(agent) => agent,
        Err(_) => return Err(settle_stale(&mut w, &item)),
    };
    if let Some(host) = item.host_id.as_deref() {
        if w.catalog.store.host(host).is_err() {
            return Err(settle_stale(&mut w, &item));
        }
    }
    if let Some(session) = item.session_id.as_deref() {
        if !w.sessions.iter().any(|s| s.id == session && s.can_view(&agent)) {
            return Err(settle_stale(&mut w, &item));
        }
    }
    let inner: Value =
        serde_json::from_str(&item.snapshot).map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let result = if matches!(
        item.op.as_str(),
        "exec" | "file_write" | "file_mkdir" | "file_rename" | "file_delete" | "file_upload"
            | "branch"
    ) {
        w.in_flight += 1;
        drop(w);
        let value = outside(
            state,
            &agent,
            &inner,
            &item.op,
            clock,
            &Reauth::Approval {
                agent: &item.agent,
                fp: &item.fp,
            },
        )
        .await;
        w = state.lock().await;
        w.in_flight -= 1;
        value
    } else {
        w.local(&agent, &inner, &item.op, now(clock)).await
    };
    let reply = match result {
        Ok(v) => ok(v),
        Err(e) => safe_error(e),
    };
    w.catalog
        .store
        .approval_store_result(&item.id, &reply)?;
    w.catalog
        .store
        .finish(&item.agent, &item.request, &reply)?;
    if reply["ok"] == true && !matches!(item.op.as_str(), "input" | "resize") {
        let target = inner["session_id"]
            .as_str()
            .or(inner["host_id"].as_str())
            .or(reply["data"]["id"].as_str())
            .or(reply["data"]["session_id"].as_str())
            .unwrap_or_default();
        w.catalog.store.audit(&item.agent, &item.op, target)?;
    }
    w.catalog
        .store
        .audit(&actor.id, "approval_approve", &item.id)?;
    let code = reply["code"].as_str().unwrap_or("SERVICE_ERROR").to_string();
    if reply["ok"] == true {
        Ok(reply["data"].clone())
    } else {
        bail!(code)
    }
}

/// 已决项的幂等重放：与首次决定同形。
fn decided(item: &Approval) -> Result<Value> {
    match item.status.as_str() {
        "denied" => Ok(json!({"request_id": &item.request, "denied": true})),
        "approved" => {
            let Some(raw) = item.result.as_ref() else {
                bail!("RESULT_UNKNOWN")
            };
            let reply: Value =
                serde_json::from_str(raw).map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
            let code = reply["code"].as_str().unwrap_or("SERVICE_ERROR").to_string();
            if reply["ok"] == true {
                Ok(reply["data"].clone())
            } else {
                bail!(code)
            }
        }
        "stale" => bail!("APPROVAL_STALE"),
        _ => bail!("APPROVAL_EXPIRED"),
    }
}

/// STALE 落账：授权或目标已变化，不执行原操作。
fn settle_stale(w: &mut Workspace, item: &Approval) -> anyhow::Error {
    let reply = safe_error(anyhow::anyhow!("APPROVAL_STALE"));
    let _ = w.catalog.store.approval_mark(&item.id, "stale", Some(&reply));
    let _ = w.catalog.store.finish(&item.agent, &item.request, &reply);
    anyhow::anyhow!("APPROVAL_STALE")
}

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
                let (workspace, devices, required) = db.recovery_config()?.map_or(
                    (Value::Null, Value::Array(Vec::new()), 0),
                    |(w, d, r)| (json!(w), d, r),
                );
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
                Ok(json!({"workspace":workspace,"devices":devices,"required":required,"ready":true}))
            }
            "recovery_intake" => {
                // 接入设备标识由用户从新设备本地读出后带外录入（1:1 配对
                // 链路下发起方无法同时绑定候选与确认方）；64 位指纹不可伪造。
                let device = device_id(&req["device"])?.to_owned();
                let (workspace, _devices, required) = self.recovery_ready()?;
                let id = Uuid::new_v4().simple().to_string();
                db.recovery_intake_create(&id, &workspace, &device)?;
                Ok(json!({"intake":id,"workspace":workspace,"device":device,"required":required,"confirmed":[],"granted":false}))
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
                    verify_proof(issuer, granted_key, signature, &serde_json::to_string(&body)?),
                    "FORBIDDEN"
                );
                db.recovery_claim(workspace, intake, device, issuer)?;
                Ok(json!({"workspace":workspace,"intake":intake,"granted":true}))
            }
            _ => bail!("UNKNOWN_OPERATION"),
        }
    }
}

// ══ Q64 独立加密备份：.nyoru-backup 文件格式与目录滚动 ══
// 布局：b"NYORUBKP"(8B) + 版本(1B) + salt(16B) + nonce(12B) + AES-256-GCM
// 密文(负载 JSON+tag)。密钥 PBKDF2-HMAC-SHA256(口令, salt, 10 万轮, 32B)。
// 负载自带 format/version 字段，向后兼容按版本号判断。
const BACKUP_MAGIC: &[u8; 8] = b"NYORUBKP";
const BACKUP_VERSION: u8 = 1;
const BACKUP_ROUNDS: u32 = 100_000;

fn wall() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 公历日期（Howard Hinnant 算法）：Unix 天数 → (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// UTC 时间戳，文件名即排序键：nyoru-backup-YYYYMMDDTHHMMSSZ.nyoru-backup。
fn utc_stamp(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
}

fn backup_key(passphrase: &str, salt: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0u8; 32]);
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(BACKUP_ROUNDS).expect("nonzero"),
        salt,
        passphrase.as_bytes(),
        &mut *key,
    );
    key
}

fn backup_seal(payload: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    let rng = ring::rand::SystemRandom::new();
    let salt: [u8; 16] =
        ring::rand::generate::<[u8; 16]>(&rng)
            .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?
            .expose();
    let nonce: [u8; 12] =
        ring::rand::generate::<[u8; 12]>(&rng)
            .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?
            .expose();
    let key = backup_key(passphrase, &salt);
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key[..])
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let sealing = ring::aead::LessSafeKey::new(unbound);
    let mut buf = payload.to_vec();
    sealing
        .seal_in_place_append_tag(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::empty(),
            &mut buf,
        )
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let mut out = Vec::with_capacity(8 + 1 + 16 + 12 + buf.len());
    out.extend_from_slice(BACKUP_MAGIC);
    out.push(BACKUP_VERSION);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// 魔数/版本不符、口令不对或密文损坏统一 BACKUP_DECRYPT，不区分细节。
fn backup_open(file: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    ensure!(file.len() > 8 + 1 + 16 + 12, "BACKUP_DECRYPT");
    ensure!(
        file.starts_with(BACKUP_MAGIC) && file[8] == BACKUP_VERSION,
        "BACKUP_DECRYPT"
    );
    let salt = &file[9..25];
    let nonce: [u8; 12] = file[25..37]
        .try_into()
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    let key = backup_key(passphrase, salt);
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key[..])
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    let opening = ring::aead::LessSafeKey::new(unbound);
    let mut buf = file[37..].to_vec();
    let plain = opening
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::empty(),
            &mut buf,
        )
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    Ok(plain.to_vec())
}

/// 以私有权限写入备份，并用临时文件 + 硬链接完成同目录原子落盘。
/// 硬链接创建失败时不会覆盖同名旧备份，因此同一秒内的导出会顺延文件名。
fn backup_write(dir: &str, bytes: &[u8], created: u64) -> Result<PathBuf> {
    let dir = Path::new(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    }

    let temp = dir.join(format!(
        ".nyoru-backup-{}-{}.tmp",
        utc_stamp(created),
        Uuid::new_v4().simple()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(_) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(&temp);
            return Err(anyhow!("BACKUP_WRITE_FAILED"));
        }
    }
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(anyhow!("BACKUP_WRITE_FAILED"));
    }
    drop(file);

    for offset in 0..1000u64 {
        let path = dir.join(format!(
            "nyoru-backup-{}.nyoru-backup",
            utc_stamp(created.saturating_add(offset))
        ));
        match std::fs::hard_link(&temp, &path) {
            Ok(()) => {
                if std::fs::remove_file(&temp).is_err() {
                    let _ = std::fs::remove_file(&path);
                    return Err(anyhow!("BACKUP_WRITE_FAILED"));
                }
                #[cfg(unix)]
                {
                    if let Ok(directory) = OpenOptions::new().read(true).open(dir) {
                        let _ = directory.sync_all();
                    }
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                match backup_create_new(&path, bytes) {
                    Ok(()) => {
                        if std::fs::remove_file(&temp).is_err() {
                            let _ = std::fs::remove_file(&path);
                            return Err(anyhow!("BACKUP_WRITE_FAILED"));
                        }
                        return Ok(path);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        let _ = std::fs::remove_file(&temp);
                        return Err(anyhow!("BACKUP_WRITE_FAILED"));
                    }
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(&temp);
                return Err(anyhow!("BACKUP_WRITE_FAILED"));
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(anyhow!("BACKUP_WRITE_FAILED"))
}

/// 硬链接不可用时的跨文件系统兜底。create_new 仍然保证不会覆盖旧文件，
/// 代价是目标文件本身不是原子替换，写入期间进程崩溃可能留下不完整文件。
fn backup_create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// 目录滚动：只清理本产品命名（nyoru-backup-*.nyoru-backup）的文件，
/// 按文件名序保留最近 keep 个；删除失败留待下次备份再试。
fn backup_retain(dir: &str, keep: usize) {
    let Ok(names) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<String> = names
        .flatten()
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("nyoru-backup-") && n.ends_with(".nyoru-backup"))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort();
    for name in &files[..files.len() - keep] {
        let _ = std::fs::remove_file(Path::new(dir).join(name));
    }
}

/// 备份条目 → (Host, 凭据)。字段口径与 add_host/import 一致，坏行即坏文件。
fn backup_entry(e: &Value) -> Result<(Host, crate::Credentials)> {
    let bad = || anyhow::anyhow!("BACKUP_DECRYPT");
    let id = as_id(&e["id"]).map_err(|_| bad())?;
    let cred: crate::Credentials =
        serde_json::from_value(e["secret"].clone()).map_err(|_| bad())?;
    catalog::validate_credential(&cred).map_err(|_| bad())?;
    let name = e["name"].as_str().ok_or_else(bad)?;
    ensure!(!name.is_empty() && name.len() <= 96, "BACKUP_DECRYPT");
    let host = e["host"].as_str().ok_or_else(bad)?;
    catalog::validate_endpoint_host(host).map_err(|_| bad())?;
    let username = e["username"].as_str().ok_or_else(bad)?;
    ensure!(!username.is_empty() && username.len() <= 128, "BACKUP_DECRYPT");
    let port = e["port"]
        .as_u64()
        .filter(|p| (1..=65535).contains(p))
        .ok_or_else(bad)? as u16;
    let fingerprint = match e.get("fingerprint") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        _ => return Err(bad()),
    };
    ensure!(fingerprint.is_empty() || (fingerprint.starts_with("SHA256:") && fingerprint.len() == 50), "BACKUP_DECRYPT");
    let tags = match e.get("tags") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        _ => return Err(bad()),
    };
    ensure!(tags.len() <= 500, "BACKUP_DECRYPT");
    let group = match e.get("group") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(as_id(v).map_err(|_| bad())?.to_owned()),
    };
    let jump: Vec<String> = match e.get("jump") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(list)) => {
            ensure!(list.len() <= 16, "BACKUP_DECRYPT");
            list.iter()
                .map(|v| Ok(as_id(v).map_err(|_| bad())?.to_owned()))
                .collect::<Result<_>>()?
        }
        _ => return Err(bad()),
    };
    Ok((
        Host {
            id: id.to_owned(),
            name: name.to_owned(),
            host: host.to_owned(),
            port,
            username: username.to_owned(),
            fingerprint: fingerprint.to_owned(),
            tags: tags.to_owned(),
            protected: false,
            keychain: false,
            group,
            jump,
        },
        cred,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_operations_require_receipts() {
        assert!(effect("backup_config_set"));
        assert!(effect("recording_start"));
        assert!(effect("recording_delete"));
        assert!(!effect("backup_config_get"));
        assert!(!effect("recording_read"));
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
            "group": "site-a",
            "jump": [],
            "secret": {"kind": "key", "pem": "PRIVATE KEY", "passphrase": null}
        });
        assert!(backup_entry(&valid).is_ok());

        let mut bad_secret = valid.clone();
        bad_secret["secret"]["pem"] = json!("");
        assert!(backup_entry(&bad_secret).is_err());

        let mut bad_host = valid.clone();
        bad_host["host"] = json!("db.example.com:22/invalid");
        assert!(backup_entry(&bad_host).is_err());

        let mut bad_group = valid;
        bad_group["group"] = json!("group with spaces");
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
