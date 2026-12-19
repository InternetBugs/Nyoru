//! Nyoru SSH transport. All trust material and credentials come from the caller.
//! No system SSH configuration, agents, key files or known_hosts are consulted.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use russh::keys::{
    HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key, ssh_key::Fingerprint,
};
use russh::{Channel, ChannelMsg, Disconnect, client};
use tokio::time::timeout;
use zeroize::{ZeroizeOnDrop, Zeroizing};

mod sftp;
pub use sftp::{BeforeSftp, FileEntry, file_list, file_read, file_write};

const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const EXEC_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_LIMIT: usize = 1024 * 1024;

pub struct Config {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// OpenSSH SHA256 fingerprint confirmed independently by the user.
    pub fingerprint: String,
    pub auth: Auth,
    pub cols: u16,
    pub rows: u16,
}

#[derive(ZeroizeOnDrop)]
pub enum Auth {
    Password(String),
    PrivateKey {
        pem: String,
        passphrase: Option<String>,
    },
}

pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    /// Only a server-supplied exit status counts. None means unknown.
    pub exit_code: Option<u32>,
}

enum HostKey {
    Probe,
    Pinned(Fingerprint),
}

#[derive(Debug)]
enum HandshakeError {
    Observed(Fingerprint),
    Mismatch,
    Transport,
}

impl From<russh::Error> for HandshakeError {
    fn from(_: russh::Error) -> Self {
        Self::Transport
    }
}

impl client::Handler for HostKey {
    type Error = HandshakeError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let actual = key.public_key().fingerprint(HashAlg::Sha256);
        match self {
            // End the handshake here. A probe cannot produce an authenticated handle.
            Self::Probe => Err(HandshakeError::Observed(actual)),
            Self::Pinned(expected) if *expected == actual => Ok(true),
            Self::Pinned(_) => Err(HandshakeError::Mismatch),
        }
    }
}

fn client_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        nodelay: true,
        keepalive_interval: Some(Duration::from_secs(20)),
        inactivity_timeout: Some(Duration::from_secs(90)),
        channel_buffer_size: 32,
        ..Default::default()
    })
}

/// Observe a host key without authenticating or saving it. Verify it out of band.
pub async fn probe(host: &str, port: u16) -> Result<String> {
    let handshake = client::connect(client_config(), (host, port), HostKey::Probe);
    match timeout(SETUP_TIMEOUT, handshake).await {
        Ok(Err(HandshakeError::Observed(key))) => Ok(key.to_string()),
        Err(_) => bail!("SSH 主机指纹探测超时"),
        _ => bail!("SSH 主机指纹探测失败"),
    }
}

struct Session {
    client: client::Handle<HostKey>,
    channel: Channel<client::Msg>,
}

async fn open(config: Config) -> Result<Session> {
    let fingerprint = config
        .fingerprint
        .parse::<Fingerprint>()
        .ok()
        .filter(|key| key.is_sha256())
        .ok_or_else(|| anyhow!("需要有效的 SHA256 主机指纹"))?;
    let mut client = client::connect(
        client_config(),
        (config.host.as_str(), config.port),
        HostKey::Pinned(fingerprint),
    )
    .await
    .map_err(|err| match err {
        HandshakeError::Mismatch => anyhow!("SSH 主机指纹不匹配，已停止登录"),
        _ => anyhow!("SSH 连接或握手失败"),
    })?;
    authenticate(&mut client, config.user, config.auth).await?;
    let channel = client
        .channel_open_session()
        .await
        .map_err(|_| anyhow!("SSH 会话通道打开失败"))?;
    Ok(Session { client, channel })
}

async fn authenticate(
    client: &mut client::Handle<HostKey>,
    user: String,
    mut auth: Auth,
) -> Result<()> {
    let response = match &mut auth {
        // russh takes ownership and clears its password on drop.
        Auth::Password(secret) => {
            client
                .authenticate_password(user, std::mem::take(secret))
                .await
        }
        Auth::PrivateKey { pem, passphrase } => {
            // Encrypted key decoding can be CPU intensive. Keep it off the runtime thread.
            let pem = Zeroizing::new(std::mem::take(pem));
            let passphrase = Zeroizing::new(passphrase.take());
            let key =
                tokio::task::spawn_blocking(move || decode_secret_key(&pem, passphrase.as_deref()))
                    .await
                    .map_err(|_| anyhow!("SSH 私钥解析失败"))?
                    .map_err(|_| anyhow!("SSH 私钥格式或口令无效"))?;
            let hash = if key.algorithm().is_rsa() {
                let advertised = client
                    .best_supported_rsa_hash()
                    .await
                    .map_err(|_| anyhow!("SSH 签名算法协商失败"))?;
                Some(advertised.flatten().unwrap_or(HashAlg::Sha256))
            } else {
                None
            };
            client
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
        }
    }
    .map_err(|_| anyhow!("SSH 身份验证中断"))?;
    ensure!(response.success(), "SSH 身份验证失败");
    Ok(())
}

/// One SSH login and one persistent, exclusively borrowed PTY.
pub struct Shell {
    session: Option<Session>,
    initial_output: Vec<u8>,
}

/// Wait for positive replies to both requests before handing control to the Worker.
pub async fn connect(config: Config) -> Result<Shell> {
    let (cols, rows) = (config.cols, config.rows);
    ensure!(cols > 0 && rows > 0, "终端尺寸必须大于零");
    timeout(SETUP_TIMEOUT, async {
        let mut session = open(config).await?;
        let mut initial_output = Vec::new();
        let channel = &mut session.channel;
        channel
            .request_pty(true, "xterm-256color", cols.into(), rows.into(), 0, 0, &[])
            .await
            .map_err(|_| anyhow!("SSH 终端请求发送失败"))?;
        wait_for_success(channel, &mut initial_output).await?;
        channel
            .request_shell(true)
            .await
            .map_err(|_| anyhow!("SSH Shell 请求发送失败"))?;
        wait_for_success(channel, &mut initial_output).await?;
        Ok(Shell {
            session: Some(session),
            initial_output,
        })
    })
    .await
    .map_err(|_| anyhow!("SSH 终端连接超时"))?
}

async fn wait_for_success(channel: &mut Channel<client::Msg>, early: &mut Vec<u8>) -> Result<()> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                ensure!(
                    early.len() + data.len() <= OUTPUT_LIMIT,
                    "SSH 终端启动输出超限"
                );
                early.extend_from_slice(&data);
            }
            Some(ChannelMsg::WindowAdjusted { .. } | ChannelMsg::XonXoff { .. }) => (),
            _ => bail!("SSH 终端请求被拒绝或连接已断开"),
        }
    }
}

impl Shell {
    /// Cancel-safe in tokio::select!. No await between receiving data and returning it.
    /// The caller can wait indefinitely while the idle connection is healthy.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        if !self.initial_output.is_empty() {
            return Some(std::mem::take(&mut self.initial_output));
        }
        loop {
            match self.session.as_mut()?.channel.wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    return Some(data.to_vec());
                }
                None | Some(ChannelMsg::Close | ChannelMsg::Eof) => {
                    self.session = None;
                    return None;
                }
                _ => (),
            }
        }
    }

    fn channel(&self) -> Result<&Channel<client::Msg>> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| anyhow!("SSH 终端已关闭"))?;
        ensure!(!session.client.is_closed(), "SSH 连接已断开");
        Ok(&session.channel)
    }

    /// Success means queued locally. A cancelled or failed write can be partial. Never replay it.
    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        timeout(IO_TIMEOUT, self.channel()?.data(data))
            .await
            .map_err(|_| anyhow!("SSH 写入超时，结果未知"))?
            .map_err(|_| anyhow!("SSH 写入失败，结果未知"))
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        ensure!(cols > 0 && rows > 0, "终端尺寸必须大于零");
        timeout(
            IO_TIMEOUT,
            self.channel()?
                .window_change(cols.into(), rows.into(), 0, 0),
        )
        .await
        .map_err(|_| anyhow!("SSH 终端尺寸调整超时"))?
        .map_err(|_| anyhow!("SSH 终端尺寸调整失败"))
    }

    pub async fn close(&mut self) -> Result<()> {
        self.initial_output.clear();
        let Some(session) = self.session.take() else {
            return Ok(());
        };
        timeout(IO_TIMEOUT, async {
            session.channel.close().await?;
            session
                .client
                .disconnect(Disconnect::ByApplication, "", "")
                .await
        })
        .await
        .map_err(|_| anyhow!("SSH 终端关闭超时"))?
        .map_err(|_| anyhow!("SSH 终端关闭失败"))
    }
}

/// The command was never submitted. This marker is not used once exec begins.
#[derive(Debug)]
pub struct BeforeExec;

impl std::fmt::Display for BeforeExec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SSH 连接未建立，命令未发送")
    }
}

/// One command on a separate connection. Cap stdout and stderr together at 1 MiB.
/// Timeouts and lost connections do not imply the remote command has stopped.
pub async fn exec(config: Config, command: &str) -> Result<ExecResult> {
    let mut session = timeout(SETUP_TIMEOUT, open(config))
        .await
        .map_err(|_| anyhow!("SSH 连接超时"))
        .and_then(|result| result)
        .map_err(|e| e.context(BeforeExec))?;
    timeout(EXEC_TIMEOUT, run(&mut session.channel, command))
        .await
        .map_err(|_| anyhow!("SSH 命令超时，结果未知"))?
}

async fn run(channel: &mut Channel<client::Msg>, command: &str) -> Result<ExecResult> {
    channel
        .exec(true, command)
        .await
        .map_err(|_| anyhow!("SSH 命令请求失败，结果未知"))?;
    channel
        .eof()
        .await
        .map_err(|_| anyhow!("SSH 命令输入关闭失败，结果未知"))?;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut exit_code = None;
    let mut accepted = false;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => accepted = true,
            Some(ChannelMsg::Failure | ChannelMsg::OpenFailure(_)) => bail!("SSH 命令被拒绝"),
            Some(ChannelMsg::Data { data }) => {
                ensure!(
                    stdout.len() + stderr.len() + data.len() <= OUTPUT_LIMIT,
                    "SSH 命令输出超限"
                );
                stdout.extend_from_slice(&data);
            }
            Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                ensure!(
                    stdout.len() + stderr.len() + data.len() <= OUTPUT_LIMIT,
                    "SSH 命令输出超限"
                );
                stderr.extend_from_slice(&data);
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => exit_code = Some(exit_status),
            // EOF can precede exit-status. Keep draining until the channel closes.
            Some(ChannelMsg::Close) if accepted => break,
            Some(ChannelMsg::Close) | None => bail!("SSH 命令连接中断，结果未知"),
            _ => (),
        }
    }
    // Invalid UTF-8 bytes can expand into multi-byte replacement characters.
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    ensure!(
        stdout.len() + stderr.len() <= OUTPUT_LIMIT,
        "SSH 命令输出超限"
    );
    Ok(ExecResult {
        stdout: stdout.into_owned(),
        stderr: stderr.into_owned(),
        exit_code,
    })
}
