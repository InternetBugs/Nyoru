//! One bounded, authenticated request per local connection. No implicit retries.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use uuid::Uuid;

pub fn default_home() -> PathBuf {
    if let Some(dir) = env::var_os("NYORU_HOME").filter(|p| !p.is_empty()) {
        return dir.into();
    }
    #[cfg(windows)]
    if let Some(dir) = env::var_os("LOCALAPPDATA") {
        return PathBuf::from(dir).join("Nyoru").join("personal");
    }
    std::env::home_dir()
        .expect("Set NYORU_HOME to a private directory")
        .join(".nyoru-preview")
}

pub fn private_dir(home: &Path) -> Result<()> {
    ensure!(!home.as_os_str().is_empty(), "empty data directory");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(home)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            home.metadata()?.permissions().mode() & 0o077 == 0,
            "Use a private 0700 directory for NYORU_HOME"
        );
    }
    Ok(())
}

pub fn new_secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn create_private(path: &Path, content: &[u8]) -> Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(content)?;
    file.sync_all()?;
    Ok(())
}

pub fn secret_file(home: &Path, file: &str, create: bool) -> Result<String> {
    let path = home.join(file);
    if create && !path.try_exists()? {
        create_private(&path, new_secret().as_bytes())?;
    }
    let key = fs::read_to_string(path)?.trim().to_owned();
    ensure!(
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid credential file: {file}"
    );
    Ok(key)
}
pub fn owner_token(home: &Path) -> Result<String> {
    secret_file(home, "owner.token", false)
}

#[derive(Serialize, Deserialize)]
pub struct Envelope {
    pub token: String,
    pub request: Value,
    #[serde(default)]
    pub worker_token: String,
    #[serde(default)]
    pub web: bool,
}

pub fn ok(data: Value) -> Value {
    json!({"ok":true,"data":data})
}
pub fn error(code: &str, message: &str) -> Value {
    json!({"ok":false,"code":code,"message":message})
}

const MAX_FRAME: usize = 16 * 1024 * 1024;
pub async fn send<T: Serialize>(s: &mut (impl AsyncWrite + Unpin), value: &T) -> Result<()> {
    let buf = serde_json::to_vec(value)?;
    ensure!(buf.len() <= MAX_FRAME, "frame too large");
    s.write_u32(buf.len() as u32).await?;
    s.write_all(&buf).await?;
    s.flush().await?;
    Ok(())
}
pub async fn receive<T: serde::de::DeserializeOwned>(
    s: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> Result<T> {
    let len = s.read_u32().await? as usize;
    ensure!(len > 0 && len <= limit.min(MAX_FRAME), "invalid frame size");
    let mut buf = vec![0; len];
    s.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

#[derive(Clone, Copy)]
pub enum Service {
    Daemon,
    Worker,
}
impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::Daemon => "daemon",
            Self::Worker => "worker",
        }
    }
    fn address(self, home: &Path) -> Result<PathBuf> {
        #[cfg(windows)]
        {
            use sha2::{Digest, Sha256};
            // Random per-installation namespace keeps pipe names private between local accounts.
            let nonce = secret_file(home, "endpoint.key", false)?;
            let hash = Sha256::digest(format!(
                "{}:{}",
                home.canonicalize()?.to_string_lossy().to_lowercase(),
                nonce
            ));
            Ok(PathBuf::from(format!(
                r"\\.\pipe\nyoru-{}-{hash:x}",
                self.name()
            )))
        }
        #[cfg(unix)]
        {
            Ok(home.join(format!("{}.sock", self.name())))
        }
    }
}

#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
#[cfg(windows)]
type Peer = NamedPipeServer;
#[cfg(unix)]
type Peer = tokio::net::UnixStream;

pub struct Listener {
    _lock: fs::File,
    #[cfg(windows)]
    address: PathBuf,
    #[cfg(windows)]
    inner: NamedPipeServer,
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
}
impl Listener {
    pub fn bind(home: &Path, service: Service) -> Result<Self> {
        private_dir(home)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.join(format!("{}.lock", service.name())))?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .context("service already running in this directory")?;
        #[cfg(windows)]
        secret_file(home, "endpoint.key", true)?;
        let address = service.address(home)?;
        #[cfg(windows)]
        {
            let inner = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&address)?;
            Ok(Self {
                _lock: lock,
                inner,
                address,
            })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if let Ok(meta) = address.symlink_metadata() {
                ensure!(
                    meta.file_type().is_socket(),
                    "refusing to replace non-socket"
                );
                fs::remove_file(&address)?;
            }
            let inner = tokio::net::UnixListener::bind(address)?;
            Ok(Self { _lock: lock, inner })
        }
    }
    pub async fn accept(&mut self) -> Result<Peer> {
        #[cfg(windows)]
        {
            self.inner.connect().await?;
            let next = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.address)?;
            Ok(std::mem::replace(&mut self.inner, next))
        }
        #[cfg(unix)]
        {
            Ok(self.inner.accept().await?.0)
        }
    }
}

async fn dial(home: &Path, service: Service) -> Result<impl AsyncRead + AsyncWrite + Unpin + Send> {
    let addr = service.address(home)?;
    #[cfg(windows)]
    {
        // Retry connecting only. Never resend a request on a new connection.
        for _ in 0..50 {
            match ClientOptions::new().open(&addr) {
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                r => return Ok(r?),
            }
        }
        anyhow::bail!("service busy")
    }
    #[cfg(unix)]
    {
        Ok(tokio::net::UnixStream::connect(&addr).await?)
    }
}

pub async fn exchange(home: &Path, service: Service, body: Envelope) -> Result<Value> {
    let mut s = dial(home, service).await?;
    timeout(Duration::from_secs(60), async {
        send(&mut s, &body).await?;
        receive(&mut s, MAX_FRAME).await
    })
    .await
    .context("response timeout; check the operation before retrying")?
}

pub async fn call(home: &Path, token: &str, request: Value) -> Result<Value> {
    exchange(
        home,
        Service::Daemon,
        Envelope {
            token: token.to_owned(),
            request,
            worker_token: String::new(),
            web: false,
        },
    )
    .await
}

pub async fn worker_alive(home: &Path) -> bool {
    dial(home, Service::Worker).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn local_round_trip_and_lock() {
        let dir = env::temp_dir().join(format!("nyoru-ipc-{}", Uuid::new_v4()));
        let mut listener = Listener::bind(&dir, Service::Daemon).unwrap();
        assert!(Listener::bind(&dir, Service::Daemon).is_err());
        let task = tokio::spawn(async move {
            let mut s = listener.accept().await.unwrap();
            let envelope: Envelope = receive(&mut s, 1024).await.unwrap();
            assert_eq!(envelope.token, "test");
            send(&mut s, &ok(envelope.request)).await.unwrap();
        });
        let reply = call(&dir, "test", json!({"op":"hello"})).await.unwrap();
        assert_eq!(reply["data"]["op"], "hello");
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn oversized_frame_is_rejected_before_body() {
        let mut s = &[0xff, 0xff, 0xff, 0xff][..];
        assert!(receive::<Value>(&mut s, 1024).await.is_err());
    }
}
