//! Runtime owner of the SSH streams. Only accepts authenticated local IPC from nyorud.
mod catalog;
mod circle;
mod engine;
#[cfg(feature = "mesh-fixture")]
mod peer;
mod session;
mod snippets;
mod store;

use anyhow::{Result, ensure};
use catalog::Host;
use clap::Parser;
use engine::Workspace;
use nyoru_protocol::{Envelope, Listener, Service, error, receive, secret_file, send};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, Semaphore};
use tokio::time::timeout;
use zeroize::ZeroizeOnDrop;

#[derive(Parser)]
#[command(version, about = "Nyoru isolated session process")]
struct Args {
    #[arg(long, env = "NYORU_HOME")]
    data_dir: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Credentials {
    Password {
        secret: String,
    },
    Key {
        pem: String,
        passphrase: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certificate: Option<String>,
    },
    #[serde(alias = "key_file")]
    KeyFile {
        path: String,
        passphrase: Option<String>,
    },
    Agent,
    #[serde(alias = "keyboard_interactive")]
    KeyboardInteractive {
        #[serde(default)]
        answers: Vec<String>,
    },
}

struct Actor {
    id: String,
    owner: bool,
    local: bool,
    write: bool,
    approve: bool,
    hosts: Vec<String>,
}
impl Actor {
    fn owner() -> Self {
        Self {
            id: "owner".into(),
            owner: true,
            local: true,
            write: true,
            approve: false,
            hosts: vec![],
        }
    }
    fn can_host(&self, host: &str) -> bool {
        self.owner || self.hosts.iter().any(|id| id == host)
    }
}

fn unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn invalid() -> anyhow::Error {
    anyhow::anyhow!("INVALID_ARGUMENT")
}
fn as_id(value: &Value) -> Result<&str> {
    let id = value.as_str().ok_or_else(invalid)?;
    ensure!(
        !id.is_empty()
            && id.len() <= 96
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "INVALID_ARGUMENT"
    );
    Ok(id)
}
fn text_field<'a>(v: &'a Value, name: &str, max: usize) -> Result<&'a str> {
    let s = v[name].as_str().ok_or_else(invalid)?;
    ensure!(!s.is_empty() && s.len() <= max, "INVALID_ARGUMENT");
    Ok(s)
}
fn safe_error(e: anyhow::Error) -> Value {
    let s = e.to_string();
    // 解析错误携带行号或原因，只透出这段前缀后的说明。
    if let Some(detail) = s.strip_prefix("IMPORT_PARSE_FAILED") {
        let message = if detail.trim().is_empty() {
            "导入内容解析失败，请检查来源格式"
        } else {
            &format!("导入内容解析失败：{}", detail.trim())
        };
        return error("IMPORT_PARSE_FAILED", message);
    }
    let code = if s.len() <= 42 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
        s.as_str()
    } else {
        "SERVICE_ERROR"
    };
    let message = match code {
        "FORBIDDEN" => "当前身份没有权限，或授权已失效",
        "NOT_FOUND" => "找不到该记录或路径",
        "SNIPPET_NOT_FOUND" => "命令片段不存在或已被删除",
        "INVALID_ARGUMENT" => "请检查输入和必填字段",
        "DUPLICATE_ID" => "标识已存在，请换一个新名称",
        "READ_ONLY" => "仅当前控制者可输入",
        "INPUT_BUSY" => "另一台设备正在输入。请核对画面，确认接管后再输入。",
        "STALE_CONTROL" => "控制权已变化，请刷新终端",
        "ALREADY_CLAIMED" => "任务已被其他实例领取",
        "SNAPSHOT_REQUIRED" => "请读取当前终端并核对最新画面",
        "CHALLENGE_EXPIRED" => "交互验证已超时，请重新连接",
        "PRIVATE_RECORDING" => "私密会话不可录制。",
        "RECORD_FAILED" => "无法创建录像存储，会话本身不受影响。",
        "RECIPIENT_DENIED" => "接收者缺少此主机或身份的授权",
        "EXTENSION_DISABLED" => "该扩展已被停用，启用后才能调用",
        "REQUEST_CONFLICT" => "同一请求编号不能用于不同操作",
        "RESULT_UNKNOWN" => "结果未知，请核对现场，不要自动重试",
        "RECORDED" => "请求已处理，结果不再保留。请核对状态",
        "PENDING" => "请求正在等待所有者审批",
        "APPROVAL_DENIED" => "所有者拒绝了此操作",
        "APPROVAL_EXPIRED" => "审批请求已过期，未被批准",
        "APPROVAL_STALE" => "审批请求已失效：授权或目标已变化",
        "UNLOCK_FAILED" => "口令无效或凭据无法解密",
        "SEAL_FAILED" => "凭据保存失败，请重试",
        "CREDENTIAL_REQUIRED" => "请先在执行设备上解锁或提供凭据",
        "KEYCHAIN_UNAVAILABLE" => "系统密钥库不可用，凭据保持锁定",
        "KEYCHAIN_MISSING" => "系统密钥库中没有这条凭据，凭据保持锁定",
        "KEYCHAIN_INVALID" => "系统密钥库中的凭据无效，凭据保持锁定",
        "KEYCHAIN_READ_FAILED" => "系统密钥库读取失败，凭据保持锁定",
        "KEYCHAIN_WRITE_FAILED" => "系统密钥库写入失败，凭据没有保存",
        "KEYCHAIN_DELETE_FAILED" => "系统密钥库删除失败，主机资料没有移除",
        "FINGERPRINT_CHANGED" => "主机指纹不一致，已停止登录。请独立核实",
        "FINGERPRINT_UNSET" => "主机尚未配置指纹，已停止登录。请先独立核实，再在解锁时写入",
        "SSH_AUTH" => "SSH 身份验证未通过，请检查登录账号与凭据",
        "SSH_KEY_INVALID" => "无法读取私钥，请检查文件格式和原私钥口令",
        "SSH_KEY_PASSPHRASE_REQUIRED" => "请输入私钥文件的原口令",
        "SSH_PUBLIC_KEY_INVALID" => "公钥格式有误或与私钥不匹配，请检查公钥或留空自动生成",
        "SSH_CERTIFICATE_INVALID" => "请使用与私钥匹配、签名有效的 OpenSSH 用户证书",
        "SSH_KEY_GENERATION_FAILED" => "生成 SSH 密钥失败",
        "SSH_KEY_EXISTS" => "这把密钥已在密钥库中，请直接选择它",
        "SSH_KEY_IN_USE" => "还有主机使用这把密钥，请先更换这些主机的登录凭据",
        "HOST_CHANGED" => "主机资料或登录凭据已更改，请重新打开主机",
        "SSH_FAILED" => "SSH 连接失败，请核对主机、端口、指纹和登录方式",
        "SSH_TIMEOUT" => "SSH 连接超时，请检查网络、服务器地址和端口",
        "SSH_AGENT_FAILED" => "无法使用本机 ssh-agent，请检查服务和已加载的密钥",
        "SFTP_NOT_FOUND" => "远程文件或目录不存在",
        "SFTP_PERMISSION" => "远程主机拒绝了此文件操作",
        "SFTP_FAILED" => "远程文件操作失败",
        "SFTP_TOO_LARGE" => "文件超出大小限制",
        "SFTP_FILE_EXISTS" => "远程文件已存在，未覆盖",
        "SFTP_CONFLICT" => "远程文件已被并发修改，保存被拒绝。请读取最新版本后再写入",
        "FILE_TOO_LARGE" => "文件超出当前传输上限",
        "TRANSFER_INCOMPLETE" => "分块尚未全部确认，文件没有提交",
        "TRANSFER_HASH_MISMATCH" => "文件校验失败，文件没有提交",
        "SFTP_CHUNK_TOO_LARGE" => "传输分块超过大小限制",
        "NOT_EMPTY" => "目录不为空，不能删除。请先移除其中的内容",
        "PRIVATE" => "私密终端不可分享，请另开一个会话",
        "ENDED" => "连接已结束，请新建终端",
        "LIMIT_REACHED" => "已达到本地资源上限，请先关闭不用的会话",
        "JUMP_CYCLE" => "跳板链存在循环或自指，无法建立连接",
        "FORWARD_BIND_FAILED" => "无法创建本地转发端口",
        "REVERSE_BIND_FAILED" => "无法在服务器上创建反向转发监听端口",
        "HOST_BUSY" => "此主机仍有活跃终端",
        "WORKSPACE_BUSY" => "仍有活跃连接或操作，请先结束后再退出",
        "PEER_UNPAIRED" => "请先与另一台设备配对",
        "CIRCLE_EXPIRED" => "邀请已失效，请重新生成邀请。",
        "CIRCLE_USED" => "设备已加入或邀请已使用。",
        "CIRCLE_EXISTS" => "设备已在另一个设备圈，请先退出。",
        "CIRCLE_BUSY" => "已有待核对的设备，请先确认或取消。",
        "CIRCLE_CANCELLED" => "配对已取消或连接已中断。",
        "CIRCLE_CONFLICT" => "两端成员变更冲突，已暂停交换数据。",
        "LAST_ADMIN" => "请先设置另一台管理设备。",
        "NO_ADDRESS" => "请选择可达的地址或填写域名和端口。",
        "PEER_CONFLICT" => "对端已有不同的数据，请核对后手动处理",
        "NOT_CLAIMED" => "请先领取任务",
        "PEER_UNREACHABLE" => "暂时无法联系对方设备，请检查设备状态和连接地址。",
        "EXCLUSIVE_HELD" => "此主机的严格独占已由另一台设备持有",
        "RECOVERY_NOT_CONFIGURED" => "尚未配置联合恢复设备，请先完成恢复配置",
        "RECOVERY_NOT_DESIGNATED" => "该设备不在联合恢复指定名单中，确认不计入",
        "RECOVERY_QUORUM" => "联合确认人数不足，尚不能授予管理权",
        "RECOVERY_DUPLICATE" => "该设备已确认过，不重复计入",
        "RECOVERY_GRANTED" => "该接入已完成授权，不能重复授予",
        "BACKUP_DECRYPT" => "备份口令不对或备份文件已损坏",
        "BACKUP_WRITE_FAILED" => "备份文件写入失败，请检查目录是否可用",
        "BACKUP_NO_CREDENTIALS" => "没有可自动备份的凭据。请解锁主机后手动选择要备份的 SSH 密钥",
        "UNKNOWN_OPERATION" => "此版本尚不支持该操作",
        _ => "操作未完成，请核对当前状态",
    };
    error(code, message)
}

#[tokio::main(worker_threads = 3)]
async fn main() -> Result<()> {
    let args = Args::parse();
    let home = args.data_dir.unwrap_or_else(nyoru_protocol::default_home);
    let mut server = Listener::bind(&home, Service::Worker)?;
    let token = Arc::new(secret_file(&home, "worker.token", true)?);
    let store = store::Store::open(&home, secret_file(&home, "owner.token", true)?, &token)?;
    let device = Arc::new(engine::Device::open(&home)?);
    let mut initial = Workspace::new(
        store,
        snippets::Snippets::open(&home)?,
        device,
        home.clone(),
    )?;
    initial.catalog.restore_saved_logins()?;
    initial.catalog.restore_platform_credentials()?;
    initial.circle.restore_credentials(&mut initial.catalog)?;
    let workspace = Arc::new(Mutex::new(initial));
    let limit = Arc::new(Semaphore::new(64));
    let start = Instant::now();
    tokio::spawn(circle::run(workspace.clone(), start));
    tokio::spawn(engine::run_monitor(workspace.clone()));
    let stop = Arc::new(tokio::sync::Notify::new());
    eprintln!("Nyoru Worker ready. Local IPC.");
    loop {
        let permit = limit.clone().acquire_owned().await?;
        let mut channel = tokio::select! {
            _ = stop.notified() => return Ok(()),
            c = server.accept() => c?,
        };
        let state = workspace.clone();
        let stopping = stop.clone();
        let key = token.clone();
        tokio::spawn(async move {
            let _slot = permit;
            let Ok(Ok(e)) = timeout(
                Duration::from_secs(8),
                receive::<Envelope>(&mut channel, 4 * 1024 * 1024),
            )
            .await
            else {
                return;
            };
            if !bool::from(key.as_bytes().ct_eq(e.worker_token.as_bytes())) {
                return;
            }
            let shutdown = e.request["op"] == "shutdown";
            let reply = engine::process(&state, e, start)
                .await
                .unwrap_or_else(safe_error);
            let _ = timeout(Duration::from_secs(12), send(&mut channel, &reply)).await;
            if shutdown && reply["ok"] == true && reply["data"]["stopping"] == true {
                stopping.notify_one();
            }
        });
    }
}
