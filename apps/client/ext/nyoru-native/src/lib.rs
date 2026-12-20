//! Rust capabilities owned by the NSH client.

mod downloads;

use std::{
    env,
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
        let service_dir = service_dir();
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
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
        .spawn()
        .map_err(|error| format!("无法启动 {name} ({error})"))?;
    timeout(Duration::from_secs(15), async {
        loop {
            if probe().await {
                return Ok(());
            }
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .map_err(|_| format!("等待 {name} 就绪超时"))?
}

fn service_dir() -> PathBuf {
    env::var_os("NYORU_SERVICE_DIR")
        .map(PathBuf::from)
        .or_else(|| env::current_exe().ok().and_then(|path| path.parent().map(Path::to_owned)))
        .unwrap_or_else(|| PathBuf::from("."))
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
