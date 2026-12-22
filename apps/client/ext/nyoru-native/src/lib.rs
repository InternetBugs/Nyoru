//! Rust capabilities owned by the NSH client.

mod agent_setup;
mod downloads;
mod stun;

use std::{
    env,
    fs::{File, TryLockError},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use nsh_core::prelude::*;
use tokio::time::{sleep, timeout};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
mod integration;

/// Native calls exposed to the Nyoru TSX client.
#[native_module("nyoru-native")]
fn native(registry: &mut Registry) {
    registry.module::<Nyoru>();
}

/// The authenticated local Nyoru client.
#[module]
pub struct Nyoru;

#[module]
impl Nyoru {
    /// Preview, install, check or remove one wizard-managed local MCP entry.
    pub async fn agent_setup(action: String, id: String, token: String) -> Result<String, String> {
        agent_setup::run(&action, id, &token).await
    }

    /// Probe a fixed group of STUN servers for this machine's outgoing IP.
    pub async fn stun_ip(region: String, ipv6: bool) -> Result<String, String> {
        stun::discover(&region, ipv6).await
    }

    /// Only return a complete invitation argument. Opening the app never accepts an invitation.
    pub async fn invitation() -> Result<String, String> {
        Ok(env::args_os()
            .skip(1)
            .filter_map(|s| s.into_string().ok())
            .find(|arg| {
                arg.len() <= 32768
                    && arg.strip_prefix("nyoru://pair/").is_some_and(|ticket| {
                        !ticket.is_empty()
                            && ticket
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    })
            })
            .unwrap_or_default())
    }

    /// Configure launch and link handling for the packaged desktop application.
    pub async fn desktop_settings(action: String) -> Result<String, String> {
        #[cfg(windows)]
        {
            integration::configure(&action)
        }
        #[cfg(not(windows))]
        {
            let _ = action;
            Ok("{}".into())
        }
    }

    /// Desktop file drops carry paths. Only return a bounded private key to the form.
    pub async fn read_private_key(path: String) -> Result<String, String> {
        const LIMIT: u64 = 128 * 1024;
        let path = Path::new(&path);
        if !path.is_absolute() || !path.is_file() {
            return Err("请拖入本机的私钥文件。".into());
        }
        let file = File::open(path).map_err(|_| "无法打开私钥文件，请检查读取权限。")?;
        let mut pem = String::new();
        file.take(LIMIT + 1)
            .read_to_string(&mut pem)
            .map_err(|_| "无法读取私钥，请检查文件格式。")?;
        if pem.len() > LIMIT as usize || !pem.contains("PRIVATE KEY-----") {
            return Err("请选择 128 KiB 以内的 SSH 私钥文件。".into());
        }
        Ok(pem)
    }

    /// Stage one download beside its chosen destination. Existing files stay untouched.
    pub async fn begin_download(id: String, path: String, size: u32) -> Result<(), String> {
        downloads::begin(&id, PathBuf::from(path), size)
    }

    /// A chunk must start at the next expected byte offset.
    pub async fn append_download(id: String, offset: u32, data: String) -> Result<(), String> {
        downloads::append(&id, offset, &data)
    }

    /// Publish only after the Worker has verified the final checksum.
    pub async fn end_download(id: String, commit: bool) -> Result<(), String> {
        downloads::end(&id, commit)
    }

    /// Starts the local services when needed and returns the active data directory.
    pub async fn start() -> Result<String, String> {
        let home = nyoru_protocol::default_home();
        nyoru_protocol::private_dir(&home).map_err(|error| error.to_string())?;
        let _lock = timeout(Duration::from_secs(30), startup_lock(&home))
            .await
            .map_err(|_| "其他窗口仍在启动后台")?
            .map_err(|_| "无法取得本机启动锁")?;
        let service_dir = service_dir()?;
        ensure_service(&home, &service_dir, "nyoru-worker", || async {
            nyoru_protocol::worker_alive(&home).await
        })
        .await?;
        ensure_service(&home, &service_dir, "nyorud", || async {
            let Ok(token) = nyoru_protocol::owner_token(&home) else {
                return false;
            };
            matches!(
                nyoru_protocol::call(&home, &token, serde_json::json!({"op":"whoami"})).await,
                Ok(reply) if reply["ok"] == true
            )
        })
        .await?;
        Ok(home.to_string_lossy().into_owned())
    }

    /// Sends one authenticated request to the local Nyoru daemon.
    pub async fn rpc(request: String) -> Result<String, String> {
        let request = serde_json::from_str(&request).map_err(|error| error.to_string())?;
        let home = nyoru_protocol::default_home();
        nyoru_protocol::private_dir(&home).map_err(|error| error.to_string())?;
        let token = nyoru_protocol::owner_token(&home).map_err(|error| error.to_string())?;
        let reply = nyoru_protocol::call(&home, &token, request)
            .await
            .map_err(|error| error.to_string())?;
        if contains_token(&reply, &token) {
            return Err("响应包含本地身份凭据，已拦截".into());
        }
        serde_json::to_string(&reply).map_err(|error| error.to_string())
    }
}

// Use the same lock as older installations while both clients may be open.
async fn startup_lock(home: &Path) -> std::io::Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("desktop-start.lock"))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => sleep(Duration::from_millis(80)).await,
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

async fn ensure_service<F, Fut>(
    home: &Path,
    service_dir: &Path,
    name: &str,
    probe: F,
) -> Result<(), String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    if probe().await {
        return Ok(());
    }
    let suffix = env::consts::EXE_SUFFIX;
    let executable = service_dir.join(format!("{name}{suffix}"));
    let mut command = Command::new(&executable);
    command
        .arg("--data-dir")
        .arg(home)
        .env("NYORU_HOME", home)
        .env_remove("NYORU_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动 {name} ({error})"))?;
    timeout(Duration::from_secs(15), async {
        loop {
            if probe().await {
                return Ok(());
            }
            if let Some(status) = child.try_wait().map_err(|_| format!("无法检查 {name}"))? {
                return Err(format!("{name} 启动失败 ({status})"));
            }
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .map_err(|_| format!("等待 {name} 就绪超时"))?
}

fn service_dir() -> Result<PathBuf, String> {
    env::var_os("NYORU_SERVICE_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(Path::to_owned))
        })
        .ok_or_else(|| "无法定位本机服务目录".to_owned())
}

fn contains_token(value: &serde_json::Value, token: &str) -> bool {
    match value {
        serde_json::Value::String(value) => value.contains(token),
        serde_json::Value::Array(values) => values.iter().any(|value| contains_token(value, token)),
        serde_json::Value::Object(fields) => fields
            .iter()
            .any(|(key, value)| key.contains(token) || contains_token(value, token)),
        _ => false,
    }
}
