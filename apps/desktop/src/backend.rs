use std::{
    env,
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use nyoru_protocol::{Service, call, owner_token, worker_alive};
use serde_json::{Value, json};
use tokio::{
    sync::Mutex,
    time::{sleep, timeout},
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_millis(80);
const START_LIMIT: Duration = Duration::from_secs(10);
const CHECK_INTERVAL: Duration = Duration::from_secs(5);

pub struct Backend {
    pub home: PathBuf,
    demo: bool,
    last_check: Mutex<Option<Instant>>,
}

impl Backend {
    pub fn new(base: PathBuf, demo: bool) -> Self {
        let home = if demo { base.join("demo") } else { base };
        Self {
            home,
            demo,
            last_check: Mutex::new(None),
        }
    }

    pub fn is_demo(&self) -> bool {
        self.demo
    }

    pub async fn rpc(&self, request: Value) -> Result<Value, String> {
        self.ensure_running().await?;
        let Ok(token) = owner_token(&self.home) else {
            *self.last_check.lock().await = None;
            return Err("无法读取本地身份，操作未发送".into());
        };
        // A dropped reply does not tell us whether the Worker already wrote the input.
        match call(&self.home, &token, request).await {
            Ok(reply) if contains_token(&reply, &token) => {
                Err("已拦截包含本地身份凭据的响应".into())
            }
            Ok(reply) => Ok(reply),
            Err(_) => {
                *self.last_check.lock().await = None;
                Err("RESULT_UNKNOWN 操作结果未知，请先核对状态，勿重复发送".into())
            }
        }
    }

    pub async fn ensure_running(&self) -> Result<(), String> {
        let mut last_check = self.last_check.lock().await;
        if last_check.is_some_and(|t| t.elapsed() < CHECK_INTERVAL) {
            return Ok(());
        }
        fs::create_dir_all(&self.home).map_err(|_| "无法创建 Nyoru 数据目录")?;
        // Coordinate separate windows/processes too. The OS releases this lock on exit.
        let _lock = timeout(START_LIMIT * 2, startup_lock(&self.home))
            .await
            .map_err(|_| "等待其他窗口启动后台超时")?
            .map_err(|_| "无法锁定 Nyoru 数据目录")?;
        let suffix = env::consts::EXE_SUFFIX;
        for (service, exe) in [
            (Service::Worker, format!("nyoru-worker{suffix}")),
            (Service::Daemon, format!("nyorud{suffix}")),
        ] {
            timeout(START_LIMIT, self.ensure_service(service, &exe))
                .await
                .map_err(|_| format!("等待 {exe} 就绪超时"))??;
        }
        *last_check = Some(Instant::now());
        Ok(())
    }

    async fn ensure_service(&self, service: Service, exe: &str) -> Result<(), String> {
        if self.probe(service).await? {
            return Ok(());
        }
        let path = env::current_exe()
            .map_err(|_| "无法定位桌面程序")?
            .with_file_name(exe);
        let mut child = self
            .command(&path)
            .spawn()
            .map_err(|e| format!("无法启动同目录的 {exe} ({e})"))?;
        loop {
            sleep(POLL).await;
            if self.probe(service).await? {
                // Dropping std::process::Child closes our handle but leaves the process running.
                return Ok(());
            }
            if let Some(status) = child.try_wait().map_err(|_| format!("无法检查 {exe}"))? {
                return Err(format!("{exe} 在就绪前退出 ({status})"));
            }
        }
    }

    fn command(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.arg("--data-dir")
            .arg(&self.home)
            .env("NYORU_HOME", &self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Silent launch on every platform: no console window, no controlling
        // terminal, and no death when the desktop window closes.
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        if self.demo {
            cmd.arg("--demo");
        }
        cmd
    }

    async fn probe(&self, service: Service) -> Result<bool, String> {
        match service {
            Service::Worker => Ok(worker_alive(&self.home).await),
            Service::Daemon => {
                let Ok(token) = owner_token(&self.home) else {
                    return Ok(false);
                };
                match call(&self.home, &token, json!({"op":"whoami"})).await {
                    Ok(reply) if reply["ok"] == true => Ok(true),
                    Ok(_) => Err("本地后台未通过身份检查".into()),
                    Err(_) => Ok(false),
                }
            }
        }
    }
}

async fn startup_lock(home: &Path) -> std::io::Result<File> {
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("desktop-start.lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) => sleep(POLL).await,
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn contains_token(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(items) => items.iter().any(|v| contains_token(v, token)),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains(token) || contains_token(v, token)),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
