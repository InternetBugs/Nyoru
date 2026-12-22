//! Minimal SFTP version 3 client supporting persistent session reuse and jump
//! chains over the workspace's single russh SSH stack.

use anyhow::{Result, anyhow, bail, ensure};
use russh::ChannelMsg;
use sha2::{Digest, Sha256};
use tokio::time::timeout;

use crate::{Config, IO_TIMEOUT, SETUP_TIMEOUT, Session, open_chain, wait_for_success};

/// The operation was never submitted. Same discipline as BeforeExec.
#[derive(Debug)]
pub struct BeforeSftp;

impl std::fmt::Display for BeforeSftp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SSH 连接未建立，文件操作未发送")
    }
}

pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub permissions: Option<u32>,
    pub mtime: Option<u32>,
}

const FXP_INIT: u8 = 1;
const FXP_VERSION: u8 = 2;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_READ: u8 = 5;
const FXP_WRITE: u8 = 6;
const FXP_LSTAT: u8 = 7;
const FXP_OPENDIR: u8 = 11;
const FXP_READDIR: u8 = 12;
const FXP_MKDIR: u8 = 14;
const FXP_REMOVE: u8 = 13;
const FXP_RMDIR: u8 = 15;
const FXP_REALPATH: u8 = 16;
const FXP_RENAME: u8 = 18;
const FXP_STAT: u8 = 17;
const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;
const FXP_DATA: u8 = 103;
const FXP_NAME: u8 = 104;
const FXP_ATTRS: u8 = 105;

const FX_READ: u32 = 0x1;
const FX_WRITE: u32 = 0x2;
const FX_CREAT: u32 = 0x8;
const FX_TRUNC: u32 = 0x10;

const ATTR_SIZE: u32 = 0x1;
const ATTR_UIDGID: u32 = 0x2;
const ATTR_PERMISSIONS: u32 = 0x4;
const ATTR_ACMODTIME: u32 = 0x8;
const ATTR_EXTENDED: u32 = 0x8000_0000;

const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_NO_SUCH_FILE: u32 = 2;
const FX_PERMISSION_DENIED: u32 = 3;

const CHUNK: usize = 32 * 1024;
const LIMIT: usize = 32 * 1024 * 1024;

/// Persistent SFTP session that can serve many operations over one SSH jump chain.
pub struct SftpClient(Sftp);

impl SftpClient {
    pub async fn connect_chain(chain: Vec<Config>) -> Result<Self> {
        let sftp = connect_chain(chain)
            .await
            .map_err(|e| e.context(BeforeSftp))?;
        Ok(Self(sftp))
    }

    pub fn is_closed(&self) -> bool {
        self.0.session.client.is_closed()
    }

    pub async fn close(self) {
        let _ = self.0.session.channel.close().await;
        let _ = self
            .0
            .session
            .client
            .disconnect(russh::Disconnect::ByApplication, "", "")
            .await;
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<FileEntry>> {
        list(&mut self.0, path).await
    }

    pub async fn realpath(&mut self, path: &str) -> Result<String> {
        let mut out = Vec::new();
        self.0.begin(&mut out, FXP_REALPATH);
        put_str(&mut out, path);
        match self.0.call(out).await? {
            Reply::Name(body) => {
                let mut c = Cursor::new(&body);
                ensure!(c.u32()? >= 1, "SFTP_NOT_FOUND");
                c.string()
            }
            Reply::Status(code) => Err(status_error(code)),
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }

    pub async fn stat(&mut self, path: &str) -> Result<Option<(u64, Option<String>)>> {
        let stat = self.0.stat(path).await?;
        Ok(stat.map(|(size, _permissions, mtime)| (size, Some(format!("{mtime}:{size}")))))
    }

    pub async fn read(&mut self, path: &str, max_bytes: u64) -> Result<(Vec<u8>, Option<String>)> {
        let version = version_of(&mut self.0, path).await?;
        let data = read(&mut self.0, path, max_bytes).await?;
        Ok((data, version))
    }

    pub async fn read_range(
        &mut self,
        path: &str,
        offset: u64,
        max_bytes: u64,
    ) -> Result<(Vec<u8>, Option<String>)> {
        let version = version_of(&mut self.0, path).await?;
        let data = read_range(&mut self.0, path, offset, max_bytes).await?;
        Ok((data, version))
    }

    pub async fn write(
        &mut self,
        path: &str,
        data: &[u8],
        overwrite: bool,
        expected_version: Option<&str>,
    ) -> Result<()> {
        write(&mut self.0, path, data, overwrite, expected_version).await
    }

    pub async fn write_chunk(
        &mut self,
        path: &str,
        offset: u64,
        data: &[u8],
        confirmed_end: Option<u64>,
    ) -> Result<()> {
        ensure!(data.len() <= 1024 * 1024, "SFTP_CHUNK_TOO_LARGE");
        write_chunk(&mut self.0, path, offset, data, confirmed_end).await
    }

    pub async fn promote(&mut self, temp: &str, target: &str, backup: &str) -> Result<()> {
        promote(&mut self.0, temp, target, backup).await
    }

    pub async fn sha256(
        &mut self,
        path: &str,
        max_bytes: u64,
    ) -> Result<(u64, String, Option<String>)> {
        sha256(&mut self.0, path, max_bytes).await
    }

    pub async fn mkdir(&mut self, path: &str) -> Result<()> {
        mkdir(&mut self.0, path).await
    }

    pub async fn rename(&mut self, path: &str, to: &str) -> Result<()> {
        rename(&mut self.0, path, to).await
    }

    pub async fn delete(&mut self, path: &str) -> Result<()> {
        delete(&mut self.0, path).await
    }
}

/// List one remote directory. Directory entries are untrusted data.
pub async fn file_list(config: Config, path: &str) -> Result<Vec<FileEntry>> {
    SftpClient::connect_chain(vec![config])
        .await?
        .list(path)
        .await
}

/// Read one remote file in full, refusing anything above max_bytes. The
/// version marker (mtime and size) is taken on the same connection.
pub async fn file_read(
    config: Config,
    path: &str,
    max_bytes: u64,
) -> Result<(Vec<u8>, Option<String>)> {
    SftpClient::connect_chain(vec![config])
        .await?
        .read(path, max_bytes)
        .await
}

/// Read a bounded range and its version marker on one SFTP connection. The
/// marker lets a resumable download refuse a file that changed mid-transfer.
pub async fn file_read_range(
    config: Config,
    path: &str,
    offset: u64,
    max_bytes: u64,
) -> Result<(Vec<u8>, Option<String>)> {
    SftpClient::connect_chain(vec![config])
        .await?
        .read_range(path, offset, max_bytes)
        .await
}

pub async fn file_stat(config: Config, path: &str) -> Result<Option<(u64, Option<String>)>> {
    SftpClient::connect_chain(vec![config])
        .await?
        .stat(path)
        .await
}

/// Only create the part before any confirmation. A missing or truncated
/// part cannot supply the bytes which the Worker has already acknowledged.
pub async fn file_write_chunk(
    config: Config,
    path: &str,
    offset: u64,
    data: &[u8],
    confirmed_end: Option<u64>,
) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .write_chunk(path, offset, data, confirmed_end)
        .await
}

/// Promote a verified temporary file. Existing destinations are moved to a
/// unique backup on the same SFTP connection first, so a server that refuses
/// rename-over-existing still gets an explicit restore attempt on failure.
/// The two SFTP renames are a best-effort commit sequence, not a cross-server
/// transaction. The caller treats an interrupted sequence as an unknown write.
pub async fn file_promote(config: Config, temp: &str, target: &str, backup: &str) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .promote(temp, target, backup)
        .await
}

async fn promote(sftp: &mut Sftp, temp: &str, target: &str, backup: &str) -> Result<()> {
    if sftp.lstat(target).await?.is_some() {
        rename(sftp, target, backup).await?;
        if let Err(error) = rename(sftp, temp, target).await {
            let _ = rename(sftp, backup, target).await;
            return Err(error);
        }
        let _ = remove_existing(sftp, backup).await;
        Ok(())
    } else {
        rename(sftp, temp, target).await
    }
}

/// Stream a remote file through SFTP and return its SHA-256 digest without
/// materializing the whole file in the Worker.
pub async fn file_sha256(
    config: Config,
    path: &str,
    max_bytes: u64,
) -> Result<(u64, String, Option<String>)> {
    SftpClient::connect_chain(vec![config])
        .await?
        .sha256(path, max_bytes)
        .await
}

async fn sha256(
    sftp: &mut Sftp,
    path: &str,
    max_bytes: u64,
) -> Result<(u64, String, Option<String>)> {
    let version = version_of(sftp, path).await?;
    let handle = sftp.open_remote(path, FX_READ).await?;
    let mut offset = 0u64;
    let mut hasher = Sha256::new();
    loop {
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_READ);
        put_bytes(&mut out, &handle);
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&(CHUNK as u32).to_be_bytes());
        match sftp.call(out).await? {
            Reply::Status(FX_EOF) => break,
            Reply::Status(code) => return Err(status_error(code)),
            Reply::Data(chunk) if chunk.is_empty() => break,
            Reply::Data(chunk) => {
                offset = offset.saturating_add(chunk.len() as u64);
                ensure!(offset <= max_bytes, "SFTP_TOO_LARGE");
                hasher.update(&chunk);
            }
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }
    let _ = sftp.close_handle(&handle).await;
    Ok((offset, format!("{:x}", hasher.finalize()), version))
}

/// Create or replace one remote file. A reply means the server confirmed
/// every chunk; anything else is an unknown outcome for the caller.
/// Some(expected) refuses the write with SFTP_CONFLICT when the remote
/// file's current version marker differs; None writes unconditionally.
/// The check and the write share one SFTP connection, so no other write can
/// slip between them.
pub async fn file_write(
    config: Config,
    path: &str,
    data: &[u8],
    overwrite: bool,
    expected_version: Option<&str>,
) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .write(path, data, overwrite, expected_version)
        .await
}

/// Create one remote directory. The parent must already exist; mkdir is
/// never recursive. A definitive refusal names the remote condition.
pub async fn file_mkdir(config: Config, path: &str) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .mkdir(path)
        .await
}

/// Rename one remote path to `to` on the same host. Both paths belong to the
/// same SFTP connection, so they cannot cross hosts or roots.
pub async fn file_rename(config: Config, path: &str, to: &str) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .rename(path, to)
        .await
}

/// Delete one remote file, symlink, or one empty directory. Uses lstat so
/// symlinks (including dangling ones and links to directories) are unlinked
/// directly rather than followed.
pub async fn file_delete(config: Config, path: &str) -> Result<()> {
    SftpClient::connect_chain(vec![config])
        .await?
        .delete(path)
        .await
}

async fn delete(sftp: &mut Sftp, path: &str) -> Result<()> {
    let Some((_, permissions, _)) = sftp.lstat(path).await? else {
        bail!("NOT_FOUND");
    };
    let is_dir = permissions & 0o170000 == 0o040000;
    if is_dir {
        let entries = list(sftp, path).await?;
        ensure!(entries.is_empty(), "NOT_EMPTY");
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_RMDIR);
        put_str(&mut out, path);
        sftp.status_ok(out).await
    } else {
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_REMOVE);
        put_str(&mut out, path);
        sftp.status_ok(out).await
    }
}

async fn mkdir(sftp: &mut Sftp, path: &str) -> Result<()> {
    let mut out = Vec::new();
    sftp.begin(&mut out, FXP_MKDIR);
    put_str(&mut out, path);
    out.extend_from_slice(&0u32.to_be_bytes());
    sftp.status_ok(out).await
}

async fn rename(sftp: &mut Sftp, path: &str, to: &str) -> Result<()> {
    let mut out = Vec::new();
    sftp.begin(&mut out, FXP_RENAME);
    put_str(&mut out, path);
    put_str(&mut out, to);
    sftp.status_ok(out).await
}

async fn remove_existing(sftp: &mut Sftp, path: &str) -> Result<()> {
    let Some((_size, permissions, _mtime)) = sftp.lstat(path).await? else {
        return Ok(());
    };
    let mut out = Vec::new();
    sftp.begin(
        &mut out,
        if permissions & 0o170000 == 0o040000 {
            FXP_RMDIR
        } else {
            FXP_REMOVE
        },
    );
    put_str(&mut out, path);
    sftp.status_ok(out).await
}

struct Sftp {
    session: Session,
    buf: Vec<u8>,
    next_id: u32,
}

async fn connect_chain(chain: Vec<Config>) -> Result<Sftp> {
    let mut session = open_chain(chain).await?;
    timeout(SETUP_TIMEOUT, async {
        session
            .channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|_| anyhow!("SSH SFTP 子系统请求失败"))?;
        let mut early = Vec::new();
        wait_for_success(&mut session.channel, &mut early).await?;
        let mut sftp = Sftp {
            session,
            buf: early,
            next_id: 0,
        };
        // The version reply carries no request id. Anything after it does.
        let mut init = vec![FXP_INIT];
        init.extend_from_slice(&3u32.to_be_bytes());
        sftp.send(&init).await?;
        let version = sftp.recv_packet().await?;
        ensure!(version.first() == Some(&FXP_VERSION), "SSH SFTP 协商失败");
        Ok(sftp)
    })
    .await
    .map_err(|_| anyhow!("SSH SFTP 连接超时"))?
}

enum Reply {
    Status(u32),
    Handle(Vec<u8>),
    Data(Vec<u8>),
    Name(Vec<u8>),
    Attrs(Vec<u8>),
}

fn status_error(code: u32) -> anyhow::Error {
    match code {
        FX_NO_SUCH_FILE => anyhow!("SFTP_NOT_FOUND"),
        FX_PERMISSION_DENIED => anyhow!("SFTP_PERMISSION"),
        _ => anyhow!("SFTP_FAILED"),
    }
}

impl Sftp {
    fn begin(&mut self, out: &mut Vec<u8>, kind: u8) {
        out.push(kind);
        out.extend_from_slice(&self.next_id.to_be_bytes());
        self.next_id += 1;
    }

    async fn send(&mut self, body: &[u8]) -> Result<()> {
        let mut frame = Vec::with_capacity(body.len() + 4);
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(body);
        self.session
            .channel
            .data_bytes(frame)
            .await
            .map_err(|_| anyhow!("SSH SFTP 数据发送失败，结果未知"))
    }

    /// Wait for one complete SFTP packet. Split packets across SSH frames are
    /// reassembled; oversized or stalled servers are refused.
    async fn recv_packet(&mut self) -> Result<Vec<u8>> {
        loop {
            if self.buf.len() >= 4 {
                let n = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
                ensure!(n >= 1 && n <= LIMIT, "SSH SFTP 消息长度非法");
                if self.buf.len() - 4 >= n {
                    let body = self.buf[4..4 + n].to_vec();
                    self.buf.drain(..4 + n);
                    return Ok(body);
                }
            }
            match timeout(IO_TIMEOUT, self.session.channel.wait()).await {
                Err(_) => bail!("SSH SFTP 读取超时，结果未知"),
                Ok(None) | Ok(Some(ChannelMsg::Close | ChannelMsg::Eof)) => {
                    bail!("SSH SFTP 连接中断，结果未知")
                }
                Ok(Some(ChannelMsg::Data { data })) => {
                    ensure!(self.buf.len() + data.len() <= LIMIT, "SSH SFTP 输出超限");
                    self.buf.extend_from_slice(&data);
                }
                Ok(_) => (),
            }
        }
    }

    /// Send one request and wait for its reply. Requests are strictly serial.
    async fn call(&mut self, out: Vec<u8>) -> Result<Reply> {
        let id = u32::from_be_bytes(out[1..5].try_into().unwrap());
        self.send(&out).await?;
        let packet = self.recv_packet().await?;
        let mut c = Cursor::new(&packet);
        let kind = c.u8()?;
        let reply_id = c.u32()?;
        ensure!(reply_id == id, "SSH SFTP 应答序列错误");
        let rest = c.rest().to_vec();
        Ok(match kind {
            FXP_STATUS => Reply::Status(u32::from_be_bytes(
                rest.get(..4)
                    .ok_or_else(|| anyhow!("SSH SFTP 应答格式错误"))?
                    .try_into()
                    .unwrap(),
            )),
            FXP_HANDLE => Reply::Handle(Cursor::new(&rest).bytes()?.to_vec()),
            FXP_DATA => Reply::Data(Cursor::new(&rest).bytes()?.to_vec()),
            FXP_NAME => Reply::Name(rest),
            FXP_ATTRS => Reply::Attrs(rest),
            _ => bail!("SSH SFTP 应答类型未知"),
        })
    }

    async fn status_ok(&mut self, out: Vec<u8>) -> Result<()> {
        match self.call(out).await? {
            Reply::Status(FX_OK) => Ok(()),
            Reply::Status(code) => Err(status_error(code)),
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }

    async fn handle(&mut self, out: Vec<u8>) -> Result<Vec<u8>> {
        match self.call(out).await? {
            Reply::Handle(handle) => Ok(handle),
            Reply::Status(code) => Err(status_error(code)),
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }

    async fn close_handle(&mut self, handle: &[u8]) -> Result<()> {
        let mut out = Vec::new();
        self.begin(&mut out, FXP_CLOSE);
        put_bytes(&mut out, handle);
        self.status_ok(out).await
    }

    async fn open_remote(&mut self, path: &str, pflags: u32) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.begin(&mut out, FXP_OPEN);
        put_str(&mut out, path);
        out.extend_from_slice(&pflags.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        self.handle(out).await
    }

    /// Some((size, permissions, mtime)) following symlinks.
    async fn stat(&mut self, path: &str) -> Result<Option<(u64, u32, u32)>> {
        self.stat_kind(FXP_STAT, path).await
    }

    /// Some((size, permissions, mtime)) without following symlinks.
    async fn lstat(&mut self, path: &str) -> Result<Option<(u64, u32, u32)>> {
        self.stat_kind(FXP_LSTAT, path).await
    }

    async fn stat_kind(&mut self, kind: u8, path: &str) -> Result<Option<(u64, u32, u32)>> {
        let mut out = Vec::new();
        self.begin(&mut out, kind);
        put_str(&mut out, path);
        match self.call(out).await? {
            Reply::Attrs(attrs) => {
                let mut c = Cursor::new(&attrs);
                let (size, permissions, mtime) = parse_attrs(&mut c)?;
                Ok(Some((
                    size.unwrap_or(0),
                    permissions.unwrap_or(0),
                    mtime.unwrap_or(0),
                )))
            }
            Reply::Status(FX_NO_SUCH_FILE) => Ok(None),
            Reply::Status(code) => Err(status_error(code)),
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_be_bytes());
    out.extend_from_slice(b);
}

struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(rest: &'a [u8]) -> Self {
        Self { rest }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(self.rest.len() >= n, "SSH SFTP 应答格式错误");
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> Result<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| anyhow!("SSH SFTP 名称不是 UTF-8"))
    }
    fn rest(&mut self) -> &'a [u8] {
        self.rest
    }
}

fn parse_attrs(c: &mut Cursor) -> Result<(Option<u64>, Option<u32>, Option<u32>)> {
    let flags = c.u32()?;
    let mut size = None;
    let mut permissions = None;
    let mut mtime = None;
    if flags & ATTR_SIZE != 0 {
        size = Some(c.u64()?);
    }
    if flags & ATTR_UIDGID != 0 {
        c.u32()?;
        c.u32()?;
    }
    if flags & ATTR_PERMISSIONS != 0 {
        permissions = Some(c.u32()?);
    }
    if flags & ATTR_ACMODTIME != 0 {
        c.u32()?; // atime
        mtime = Some(c.u32()?);
    }
    if flags & ATTR_EXTENDED != 0 {
        for _ in 0..c.u32()? {
            c.bytes()?;
            c.bytes()?;
        }
    }
    Ok((size, permissions, mtime))
}

async fn list(sftp: &mut Sftp, path: &str) -> Result<Vec<FileEntry>> {
    let mut out = Vec::new();
    sftp.begin(&mut out, FXP_OPENDIR);
    put_str(&mut out, path);
    let handle = sftp.handle(out).await?;
    let mut entries = Vec::new();
    loop {
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_READDIR);
        put_bytes(&mut out, &handle);
        match sftp.call(out).await? {
            Reply::Status(FX_EOF) => break,
            Reply::Status(code) => return Err(status_error(code)),
            Reply::Name(body) => {
                let mut c = Cursor::new(&body);
                for _ in 0..c.u32()? {
                    let name = c.string()?;
                    let _longname = c.string()?;
                    let (size, permissions, mtime) = parse_attrs(&mut c)?;
                    entries.push(FileEntry {
                        is_dir: permissions.is_some_and(|p| p & 0o170000 == 0o040000),
                        is_symlink: permissions.is_some_and(|p| p & 0o170000 == 0o120000),
                        permissions,
                        mtime,
                        size: size.unwrap_or(0),
                        name,
                    });
                }
            }
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }
    // A failed close after reading all entries never invalidates the listing.
    let _ = sftp.close_handle(&handle).await;
    entries.retain(|e| e.name != "." && e.name != "..");
    Ok(entries)
}

/// The remote version marker for one path: mtime and size joined by ':'.
/// None when the path does not exist yet.
async fn version_of(sftp: &mut Sftp, path: &str) -> Result<Option<String>> {
    let stat = sftp.stat(path).await?;
    Ok(stat.map(|(size, _permissions, mtime)| format!("{mtime}:{size}")))
}

async fn read(sftp: &mut Sftp, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
    read_range(sftp, path, 0, max_bytes).await
}

async fn read_range(sftp: &mut Sftp, path: &str, offset: u64, max_bytes: u64) -> Result<Vec<u8>> {
    let handle = sftp.open_remote(path, FX_READ).await?;
    let mut data = Vec::new();
    loop {
        if data.len() as u64 == max_bytes {
            break;
        }
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_READ);
        put_bytes(&mut out, &handle);
        out.extend_from_slice(&(offset.saturating_add(data.len() as u64)).to_be_bytes());
        let request_size = (max_bytes - data.len() as u64).min(CHUNK as u64) as u32;
        out.extend_from_slice(&request_size.to_be_bytes());
        match sftp.call(out).await? {
            Reply::Status(FX_EOF) => break,
            Reply::Status(code) => return Err(status_error(code)),
            Reply::Data(chunk) if chunk.is_empty() => break,
            Reply::Data(chunk) => {
                data.extend_from_slice(&chunk);
                ensure!(data.len() as u64 <= max_bytes, "SFTP_TOO_LARGE");
            }
            _ => bail!("SSH SFTP 应答类型错误"),
        }
    }
    // A failed close after a complete read never changes what was read.
    let _ = sftp.close_handle(&handle).await;
    Ok(data)
}

async fn write_chunk(
    sftp: &mut Sftp,
    path: &str,
    offset: u64,
    data: &[u8],
    confirmed_end: Option<u64>,
) -> Result<()> {
    let flags = if let Some(end) = confirmed_end {
        let (size, _, _) = sftp
            .stat(path)
            .await?
            .ok_or_else(|| anyhow!("SFTP_NOT_FOUND"))?;
        ensure!(size >= end, "SFTP_CONFLICT");
        FX_WRITE
    } else {
        FX_WRITE | FX_CREAT | FX_TRUNC
    };
    let handle = sftp.open_remote(path, flags).await?;
    for (index, chunk) in data.chunks(CHUNK).enumerate() {
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_WRITE);
        put_bytes(&mut out, &handle);
        out.extend_from_slice(&offset.saturating_add((index * CHUNK) as u64).to_be_bytes());
        put_bytes(&mut out, chunk);
        sftp.status_ok(out).await?;
    }
    sftp.close_handle(&handle).await?;
    Ok(())
}

async fn write(
    sftp: &mut Sftp,
    path: &str,
    data: &[u8],
    overwrite: bool,
    expected_version: Option<&str>,
) -> Result<()> {
    // STAT and the write below share this connection, so the comparison is
    // as close to atomic as SFTPv3 allows: any concurrent editor changes the
    // mtime or size before this open, the conflict is caught here.
    if let Some(expected) = expected_version {
        let current = version_of(sftp, path).await?;
        ensure!(current.as_deref() == Some(expected), "SFTP_CONFLICT");
    }
    if sftp.stat(path).await?.is_some() {
        ensure!(overwrite, "SFTP_FILE_EXISTS");
    }
    let handle = sftp
        .open_remote(path, FX_WRITE | FX_CREAT | FX_TRUNC)
        .await?;
    for (index, chunk) in data.chunks(CHUNK).enumerate() {
        let mut out = Vec::new();
        sftp.begin(&mut out, FXP_WRITE);
        put_bytes(&mut out, &handle);
        out.extend_from_slice(&((index * CHUNK) as u64).to_be_bytes());
        put_bytes(&mut out, chunk);
        sftp.status_ok(out).await?;
    }
    sftp.close_handle(&handle).await?;
    Ok(())
}
