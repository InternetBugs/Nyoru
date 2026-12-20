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
pub use sftp::{
    BeforeSftp, FileEntry, file_delete, file_list, file_mkdir, file_promote, file_read,
    file_read_range, file_rename, file_sha256, file_stat, file_write, file_write_chunk,
};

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
    /// 反向转发（-R）：链尾连接校验指纹后，服务端回开的
    /// forwarded-tcpip 通道转回本机 local 端口。
    PinnedReverse {
        expected: Fingerprint,
        local: u16,
    },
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
            Self::PinnedReverse { expected, .. } if *expected == actual => Ok(true),
            Self::PinnedReverse { .. } => Err(HandshakeError::Mismatch),
        }
    }

    /// 反向转发（-R）：服务端为 remote_port 上到来的连接回开
    /// forwarded-tcpip 通道；接受后与本机 127.0.0.1:local 双向透传。
    /// 其余变体不实现反向转发，丢弃 reply 即自动回绝。
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if let Self::PinnedReverse { local, .. } = *self {
            reply.accept().await;
            tokio::spawn(async move {
                let mut stream = channel.into_stream();
                let Ok(mut socket) = tokio::net::TcpStream::connect(("127.0.0.1", local)).await
                else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
            });
        }
        Ok(())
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
        let session = open(config).await?;
        pty(session, cols, rows).await
    })
    .await
    .map_err(|_| anyhow!("SSH 终端连接超时"))?
}

async fn pty(session: Session, cols: u16, rows: u16) -> Result<Shell> {
    let mut session = session;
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
/// One command over a jump chain, same limits as exec().
pub async fn exec_chain(chain: Vec<Config>, command: &str) -> Result<ExecResult> {
    let mut session = timeout(SETUP_TIMEOUT, open_chain(chain))
        .await
        .map_err(|_| anyhow!("SSH 连接超时"))
        .and_then(|result| result)
        .map_err(|e| e.context(BeforeExec))?;
    timeout(EXEC_TIMEOUT, run(&mut session.channel, command))
        .await
        .map_err(|_| anyhow!("SSH 命令超时，结果未知"))?
}

// ---- 跳板链（jump chain）与端口转发 ----

fn pinned(config: &Config) -> Result<HostKey> {
    let fingerprint = config
        .fingerprint
        .parse::<Fingerprint>()
        .ok()
        .filter(|key| key.is_sha256())
        .ok_or_else(|| anyhow!("需要有效的 SHA256 主机指纹"))?;
    Ok(HostKey::Pinned(fingerprint))
}

fn hop_error(err: HandshakeError) -> anyhow::Error {
    match err {
        HandshakeError::Mismatch => anyhow!("SSH 主机指纹不匹配，已停止登录"),
        _ => anyhow!("SSH 连接或握手失败"),
    }
}

/// 登录 config 指向的主机：无 prev 时直连，否则穿过 prev 的 direct-tcpip 隧道。
/// 逐跳核实指纹与凭据，任一跳指纹不符即以既有的指纹语义终止。
async fn hop(
    prev: Option<client::Handle<HostKey>>,
    config: Config,
    key: HostKey,
) -> Result<client::Handle<HostKey>> {
    let connect = |handler: HostKey| async move {
        match prev {
            None => client::connect(
                client_config(),
                (config.host.as_str(), config.port),
                handler,
            )
            .await
            .map_err(hop_error),
            Some(client) => {
                let stream = client
                    .channel_open_direct_tcpip(
                        config.host.clone(),
                        config.port as u32,
                        "127.0.0.1",
                        0,
                    )
                    .await
                    .map_err(|_| anyhow!("SSH 跳板通道打开失败"))?
                    .into_stream();
                client::connect_stream(client_config(), stream, handler)
                    .await
                    .map_err(hop_error)
            }
        }
    };
    let mut client = timeout(SETUP_TIMEOUT, connect(key))
        .await
        .map_err(|_| anyhow!("SSH 连接超时"))??;
    authenticate(&mut client, config.user, config.auth).await?;
    Ok(client)
}

/// 按连接顺序逐跳登完整条链（先离开本机的一跳在前），返回链尾句柄。
/// 中间跳的句柄在让位于下一跳时丢弃；russh 会话由其后台任务保持。
async fn chain_client(chain: Vec<Config>) -> Result<client::Handle<HostKey>> {
    let mut chain = chain.into_iter();
    let Some(first) = chain.next() else {
        bail!("INVALID_ARGUMENT");
    };
    let key = pinned(&first)?;
    let mut client = hop(None, first, key).await?;
    for config in chain {
        let key = pinned(&config)?;
        client = hop(Some(client), config, key).await?;
    }
    Ok(client)
}

/// 反向转发链：逐跳登录与 chain_client 一致，仅链尾（-R 出口主机）
/// 的 handler 携带本机回连端口；单主机链时唯一一跳即出口。
async fn chain_client_reverse(
    mut chain: Vec<Config>,
    local_port: u16,
) -> Result<client::Handle<HostKey>> {
    let Some(last) = chain.pop() else {
        bail!("INVALID_ARGUMENT");
    };
    let tail = match pinned(&last)? {
        HostKey::Pinned(expected) => HostKey::PinnedReverse {
            expected,
            local: local_port,
        },
        _ => bail!("INVALID_ARGUMENT"),
    };
    let mut hops = chain.into_iter();
    let Some(first) = hops.next() else {
        return hop(None, last, tail).await;
    };
    let key = pinned(&first)?;
    let mut client = hop(None, first, key).await?;
    for config in hops {
        let key = pinned(&config)?;
        client = hop(Some(client), config, key).await?;
    }
    hop(Some(client), last, tail).await
}

async fn open_chain(chain: Vec<Config>) -> Result<Session> {
    let client = chain_client(chain).await?;
    let channel = client
        .channel_open_session()
        .await
        .map_err(|_| anyhow!("SSH 会话通道打开失败"))?;
    Ok(Session { client, channel })
}

/// 经跳板链建立交互终端。cols/rows 取链尾（目标主机）的配置。
pub async fn connect_chain(chain: Vec<Config>) -> Result<Shell> {
    let Some((cols, rows)) = chain.last().map(|config| (config.cols, config.rows)) else {
        bail!("INVALID_ARGUMENT");
    };
    ensure!(cols > 0 && rows > 0, "终端尺寸必须大于零");
    timeout(SETUP_TIMEOUT, async {
        let session = open_chain(chain).await?;
        pty(session, cols, rows).await
    })
    .await
    .map_err(|_| anyhow!("SSH 终端连接超时"))?
}

/// 沿已登录的跳板链探测目标主机指纹。jumps 为空时等价于 probe()。
pub async fn probe_chain(jumps: Vec<Config>, host: &str, port: u16) -> Result<String> {
    let mut prev = None;
    for config in jumps {
        let key = pinned(&config)?;
        prev = Some(hop(prev, config, key).await?);
    }
    let handshake = |handler: HostKey| async move {
        match prev {
            None => client::connect(client_config(), (host, port), handler).await,
            Some(client) => {
                let stream = client
                    .channel_open_direct_tcpip(host.to_owned(), port as u32, "127.0.0.1", 0)
                    .await
                    .map_err(HandshakeError::from)?
                    .into_stream();
                client::connect_stream(client_config(), stream, handler).await
            }
        }
    };
    match timeout(SETUP_TIMEOUT, handshake(HostKey::Probe)).await {
        Ok(Err(HandshakeError::Observed(key))) => Ok(key.to_string()),
        Err(_) => bail!("SSH 主机指纹探测超时"),
        _ => bail!("SSH 主机指纹探测失败"),
    }
}

/// 一条常驻的转发连接：与终端会话完全独立的 SSH 链，可反复开 direct-tcpip 流。
pub struct Forwarder {
    client: client::Handle<HostKey>,
}

impl Forwarder {
    /// 登完整条链后保持连接。chain 末位是转发出口主机。
    pub async fn connect(chain: Vec<Config>) -> Result<Self> {
        Ok(Self {
            client: chain_client(chain).await?,
        })
    }

    /// 反向转发（-R）：链尾连接携带回连回调，服务端回开的通道
    /// 由 handler 转回本机 127.0.0.1:local_port。
    pub async fn connect_reverse(chain: Vec<Config>, local_port: u16) -> Result<Self> {
        Ok(Self {
            client: chain_client_reverse(chain, local_port).await?,
        })
    }

    /// 请求服务端监听 remote_port（0 表示由服务端分配），
    /// 返回实际绑定端口。服务器拒绝（如端口占用）时报错。
    /// 协议只在服务端分配端口时才回传端口号；指定端口成功时回包无数据，
    /// russh 此时返回 0，换回请求值。
    pub async fn listen_remote(&self, remote_port: u16) -> Result<u16> {
        self.client
            .tcpip_forward("127.0.0.1", remote_port as u32)
            .await
            .map(|port| if port == 0 { remote_port } else { port as u16 })
            .map_err(|_| anyhow!("SSH 反向转发监听请求被拒绝"))
    }

    /// 打开一条到 (host, port) 的隧道流。单条流失败不影响整条连接。
    pub async fn open(&self, host: &str, port: u16) -> Result<russh::ChannelStream<client::Msg>> {
        self.client
            .channel_open_direct_tcpip(host.to_owned(), port as u32, "127.0.0.1", 0)
            .await
            .map(|channel| channel.into_stream())
            .map_err(|_| anyhow!("SSH 转发通道打开失败"))
    }

    pub async fn disconnect(&self) {
        let _ = self
            .client
            .disconnect(Disconnect::ByApplication, "", "")
            .await;
    }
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
