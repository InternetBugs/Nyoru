//! 端口转发泵、持久 SFTP 连接池与分块文件传输。
use super::*;
use std::time::{Duration, Instant};

const SFTP_IDLE_TTL: Duration = Duration::from_secs(90);
const SFTP_IDLE_PER_HOST: usize = 2;

struct PooledSftp {
    client: nyoru_ssh::SftpClient,
    last_used: Instant,
}

pub(crate) struct SftpPool {
    inner: Mutex<SftpPoolInner>,
}

struct SftpPoolInner {
    epoch: u64,
    idle: HashMap<String, Vec<PooledSftp>>,
}

impl SftpPool {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(SftpPoolInner {
                epoch: 0,
                idle: HashMap::new(),
            }),
        }
    }

    /// Drop all idle connections and bump the epoch so in-flight leases won't
    /// be returned after host credentials or jump chains changed.
    pub(crate) fn invalidate(&self) {
        if let Ok(mut guard) = self.inner.try_lock() {
            guard.epoch = guard.epoch.wrapping_add(1);
            guard.idle.clear();
        }
    }

    async fn take(&self, host_id: &str) -> (u64, Option<nyoru_ssh::SftpClient>) {
        let mut guard = self.inner.lock().await;
        let epoch = guard.epoch;
        let now = Instant::now();
        let client = guard.idle.get_mut(host_id).and_then(|list| {
            list.retain(|entry| {
                now.duration_since(entry.last_used) < SFTP_IDLE_TTL && !entry.client.is_closed()
            });
            list.pop().map(|entry| entry.client)
        });
        (epoch, client)
    }

    async fn put(&self, host_id: String, epoch: u64, client: nyoru_ssh::SftpClient) {
        if client.is_closed() {
            return;
        }
        let mut guard = self.inner.lock().await;
        if guard.epoch != epoch {
            drop(guard);
            client.close().await;
            return;
        }
        let list = guard.idle.entry(host_id).or_default();
        let now = Instant::now();
        list.retain(|entry| {
            now.duration_since(entry.last_used) < SFTP_IDLE_TTL && !entry.client.is_closed()
        });
        if list.len() < SFTP_IDLE_PER_HOST {
            list.push(PooledSftp {
                client,
                last_used: now,
            });
        } else {
            drop(guard);
            client.close().await;
        }
    }
}

/// True when an SFTP error is a definitive remote status response (meaning
/// the SSH/SFTP channel itself is still healthy and reusable).
pub(super) fn sftp_healthy_error(err: &anyhow::Error) -> bool {
    matches!(
        err.to_string().as_str(),
        "SFTP_NOT_FOUND"
            | "SFTP_PERMISSION"
            | "SFTP_FAILED"
            | "SFTP_CONFLICT"
            | "SFTP_FILE_EXISTS"
            | "SFTP_TOO_LARGE"
            | "SFTP_CHUNK_TOO_LARGE"
            | "NOT_FOUND"
            | "NOT_EMPTY"
    )
}

pub(super) struct SftpLease {
    pool: Arc<SftpPool>,
    host_id: String,
    epoch: u64,
    client: Option<nyoru_ssh::SftpClient>,
}

impl SftpLease {
    pub(super) fn client(&mut self) -> &mut nyoru_ssh::SftpClient {
        self.client.as_mut().expect("active SFTP lease")
    }

    pub(super) async fn finish(mut self, keep: bool) {
        if let Some(client) = self.client.take() {
            if keep {
                self.pool.put(self.host_id, self.epoch, client).await;
            } else {
                client.close().await;
            }
        }
    }

    pub(super) async fn finish_result<T>(self, result: &Result<T>) {
        let keep = match result {
            Ok(_) => true,
            Err(err) => sftp_healthy_error(err),
        };
        self.finish(keep).await;
    }
}

/// Acquire a pooled SFTP connection over the host's jump chain. Always
/// validates actor authorization and current credentials before reusing.
pub(super) async fn checkout_sftp(
    state: &Shared,
    actor: &Actor,
    host_id: &str,
) -> Result<SftpLease> {
    let (chain, pool) = {
        let w = state.lock().await;
        let chain = w.catalog.chain_for(actor, host_id, 80, 24)?;
        (chain, w.sftp_pool.clone())
    };
    let (epoch, cached) = pool.take(host_id).await;
    let client = match cached {
        Some(client) => client,
        None => nyoru_ssh::SftpClient::connect_chain(chain).await?,
    };
    Ok(SftpLease {
        pool,
        host_id: host_id.to_owned(),
        epoch,
        client: Some(client),
    })
}

/// 按转发 id 停止一条活动条目。pump 收到 stop 后会自行断开 SSH，
/// 不能在这里 abort，否则会跳过它的清理路径。
pub(super) fn remove_forward(forwards: &mut Vec<ForwardEntry>, id: &str) -> bool {
    if let Some(at) = forwards.iter().position(|f| f.id == id) {
        let entry = forwards.remove(at);
        let _ = entry.stop.send(());
        return true;
    }
    false
}

/// 停掉某主机的全部活动转发（忘记主机时级联调用）。
pub(super) fn stop_forwards(forwards: &mut Vec<ForwardEntry>, host_id: &str) {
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

/// 转发目标主机名校验：与 catalog::endpoint 同口径（域名/IPv4/IPv6，且
/// 不允许从主机名携带端口）。
pub(super) fn is_endpoint(host: &str) -> bool {
    !host.is_empty()
        && !host.contains('@')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:".contains(c))
}

/// 转发泵：接受本地连接，为每条连接开一个 direct-tcpip 通道双向透传。
/// 任一方向 IO 出错都只断开该连接；监听异常或 stop 信号则整个退出。
pub(super) async fn pump(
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

/// SOCKS5 dynamic forwarding pump (-D): RFC 1928 no-auth CONNECT over the
/// dedicated SSH Forwarder connection. Only binds loopback (127.0.0.1).
pub(super) async fn pump_socks5(
    listener: TcpListener,
    forwarder: Arc<nyoru_ssh::Forwarder>,
    mut stop: oneshot::Receiver<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::timeout;
    loop {
        let accepted = tokio::select! {
            _ = &mut stop => break,
            a = listener.accept() => a,
        };
        let Ok((mut socket, _)) = accepted else { break };
        let forwarder = forwarder.clone();
        tokio::spawn(async move {
            let res = timeout(Duration::from_secs(5), async {
                let mut hdr = [0u8; 2];
                socket.read_exact(&mut hdr).await?;
                if hdr[0] != 5 {
                    return Err(anyhow!("SOCKS_VERSION"));
                }
                let nmethods = hdr[1] as usize;
                let mut methods = vec![0u8; nmethods];
                socket.read_exact(&mut methods).await?;
                if !methods.contains(&0) {
                    let _ = socket.write_all(&[5, 0xff]).await;
                    return Err(anyhow!("SOCKS_AUTH"));
                }
                socket.write_all(&[5, 0]).await?;

                let mut req = [0u8; 4];
                socket.read_exact(&mut req).await?;
                if req[0] != 5 || req[1] != 1 {
                    let _ = socket.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                    return Err(anyhow!("SOCKS_CMD"));
                }
                let target_host = match req[3] {
                    1 => {
                        let mut ip = [0u8; 4];
                        socket.read_exact(&mut ip).await?;
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    3 => {
                        let len = socket.read_u8().await? as usize;
                        let mut domain = vec![0u8; len];
                        socket.read_exact(&mut domain).await?;
                        String::from_utf8(domain).map_err(|_| anyhow!("SOCKS_ADDR"))?
                    }
                    4 => {
                        let mut ip = [0u8; 16];
                        socket.read_exact(&mut ip).await?;
                        std::net::Ipv6Addr::from(ip).to_string()
                    }
                    _ => {
                        let _ = socket.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                        return Err(anyhow!("SOCKS_ADDR"));
                    }
                };
                let target_port = socket.read_u16().await?;
                if !is_endpoint(&target_host) || target_port == 0 {
                    let _ = socket.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                    return Err(anyhow!("SOCKS_TARGET"));
                }
                Ok::<(String, u16), anyhow::Error>((target_host, target_port))
            })
            .await;
            let Ok(Ok((target_host, target_port))) = res else {
                return;
            };
            match forwarder.open(&target_host, target_port).await {
                Ok(mut remote) => {
                    if socket
                        .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
                }
                Err(_) => {
                    let _ = socket.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                }
            }
        });
    }
    forwarder.disconnect().await;
}

pub(super) async fn file_transfer(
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

pub(super) async fn transfer_start(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let host_id = as_id(&req["host_id"])?;
    let path = checked_path(text_field(req, "path", 4096)?)?.to_owned();
    let direction = text_field(req, "direction", 8)?;
    ensure!(
        matches!(direction, "upload" | "download"),
        "INVALID_ARGUMENT"
    );
    let size = req["size"].as_u64().ok_or_else(invalid)?;
    ensure!(size <= TRANSFER_LIMIT, "FILE_TOO_LARGE");
    let expected_version = req["expected_version"].as_str().map(str::to_owned);
    let expected_sha256 = transfer_hash(req, "sha256")?;
    let overwrite = req["overwrite"].as_bool().unwrap_or(false);
    let id = Uuid::new_v4().simple().to_string();
    let mut lease = checkout_sftp(state, actor, host_id)
        .await
        .map_err(|e| file_failure("file_transfer_start", e))?;

    if direction == "upload" {
        let stat_res = lease.client().stat(&path).await;
        let current = match stat_res {
            Ok(v) => v,
            Err(e) => {
                lease.finish(sftp_healthy_error(&e)).await;
                return Err(file_failure("file_transfer_start", e));
            }
        };
        if let Some(expected) = expected_version.as_deref() {
            if current.as_ref().and_then(|(_, v)| v.as_deref()) != Some(expected) {
                lease.finish(true).await;
                bail!("SFTP_CONFLICT");
            }
        } else if current.is_some() && !overwrite {
            lease.finish(true).await;
            bail!("SFTP_FILE_EXISTS");
        }
        if size == 0 {
            let res = lease
                .client()
                .write_chunk(&transfer_temp_path(&path, &id), 0, &[], None)
                .await;
            lease.finish_result(&res).await;
            res.map_err(|e| file_failure("file_transfer_start", e))?;
        } else {
            lease.finish(true).await;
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

    let stat_res = lease.client().stat(&path).await;
    lease.finish_result(&stat_res).await;
    let Some((remote_size, version)) =
        stat_res.map_err(|e| file_failure("file_transfer_start", e))?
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

pub(super) async fn transfer_chunk(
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
        ensure!(
            !data.is_empty() && data.len() <= TRANSFER_CHUNK_LIMIT,
            "INVALID_ARGUMENT"
        );
        let end = offset.checked_add(data.len() as u64).ok_or_else(invalid)?;
        ensure!(end <= snapshot.size, "INVALID_ARGUMENT");
        if range_covered(&snapshot.ranges, offset, end) {
            return Ok(transfer_progress(id, &snapshot, true));
        }
        let mut lease = checkout_sftp(state, actor, &snapshot.host_id)
            .await
            .map_err(|e| file_failure("file_transfer_chunk", e))?;
        let res = lease
            .client()
            .write_chunk(
                snapshot.temp_path.as_deref().ok_or_else(invalid)?,
                offset,
                &data,
                snapshot.ranges.last().map(|&(_, end)| end),
            )
            .await;
        lease.finish_result(&res).await;
        res.map_err(|e| file_failure("file_transfer_chunk", e))?;
        let mut w = state.lock().await;
        recheck(&w.catalog.store, reauth, req)?;
        let transfer =
            confirm_chunk(&mut w, id, offset, end).map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
        return Ok(transfer_progress(id, transfer, false));
    }

    let length = req["length"]
        .as_u64()
        .filter(|n| (1..=(TRANSFER_CHUNK_LIMIT as u64)).contains(n))
        .ok_or_else(invalid)?;
    let end = offset.checked_add(length).ok_or_else(invalid)?;
    ensure!(end <= snapshot.size, "INVALID_ARGUMENT");
    let mut lease = checkout_sftp(state, actor, &snapshot.host_id)
        .await
        .map_err(|e| file_failure("file_transfer_chunk", e))?;
    let res = lease
        .client()
        .read_range(&snapshot.path, offset, length)
        .await;
    lease.finish_result(&res).await;
    let (data, version) = res.map_err(|e| file_failure("file_transfer_chunk", e))?;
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

pub(super) fn confirm_chunk<'a>(
    w: &'a mut Workspace,
    id: &str,
    start: u64,
    end: u64,
) -> Result<&'a FileTransfer> {
    let transfer = w
        .transfers
        .get_mut(id)
        .ok_or_else(|| anyhow!("NOT_FOUND"))?;
    let mut ranges = transfer.ranges.clone();
    add_range(&mut ranges, start, end);
    w.catalog.store.transfer_update_ranges(id, &ranges)?;
    transfer.ranges = ranges;
    Ok(transfer)
}

pub(super) async fn transfer_status(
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

pub(super) async fn transfer_finish(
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
    ensure!(
        ranges_complete(&snapshot.ranges, snapshot.size),
        "TRANSFER_INCOMPLETE"
    );
    let supplied_hash = transfer_hash(req, "sha256")?;
    if let (Some(initial), Some(final_hash)) = (&snapshot.expected_sha256, &supplied_hash) {
        ensure!(initial == final_hash, "TRANSFER_HASH_MISMATCH");
    }
    let expected_hash = snapshot
        .expected_sha256
        .as_ref()
        .or(supplied_hash.as_ref())
        .ok_or_else(invalid)?;
    let mut lease = checkout_sftp(state, actor, &snapshot.host_id)
        .await
        .map_err(|e| file_failure("file_transfer_finish", e))?;
    let hash_path = snapshot.temp_path.as_deref().unwrap_or(&snapshot.path);
    let sha_res = lease.client().sha256(hash_path, TRANSFER_LIMIT).await;
    let (size, digest, _) = match sha_res {
        Ok(v) => v,
        Err(e) => {
            lease.finish(sftp_healthy_error(&e)).await;
            return Err(file_failure("file_transfer_finish", e));
        }
    };
    if !(size == snapshot.size && &digest == expected_hash) {
        lease.finish(true).await;
        bail!("TRANSFER_HASH_MISMATCH");
    }

    if snapshot.upload {
        let stat_res = lease.client().stat(&snapshot.path).await;
        let current = match stat_res {
            Ok(v) => v,
            Err(e) => {
                lease.finish(sftp_healthy_error(&e)).await;
                return Err(file_failure("file_transfer_finish", e));
            }
        };
        if current.as_ref().and_then(|(_, v)| v.as_deref()) != snapshot.version.as_deref() {
            lease.finish(true).await;
            bail!("SFTP_CONFLICT");
        }
        if current.is_some() && !snapshot.overwrite {
            lease.finish(true).await;
            bail!("SFTP_FILE_EXISTS");
        }
        let temp = snapshot.temp_path.as_deref().ok_or_else(invalid)?;
        let backup = format!("{temp}.backup");
        // A crash during either remote rename leaves an uncertain outcome.
        // Record that possibility before allowing any mutation of the target.
        {
            let mut w = state.lock().await;
            if let Err(e) = recheck(&w.catalog.store, reauth, req) {
                lease.finish(true).await;
                return Err(e);
            }
            if let Err(e) = w.catalog.store.transfer_begin_commit(id) {
                lease.finish(true).await;
                return Err(e);
            }
            match w.transfers.get_mut(id) {
                Some(t) => t.committing = true,
                None => {
                    lease.finish(true).await;
                    bail!("NOT_FOUND");
                }
            }
        }
        let promote_res = lease.client().promote(temp, &snapshot.path, &backup).await;
        lease.finish_result(&promote_res).await;
        promote_res.map_err(|_| anyhow!("RESULT_UNKNOWN"))?;
    } else {
        let stat_res = lease.client().stat(&snapshot.path).await;
        lease.finish_result(&stat_res).await;
        let current = stat_res.map_err(|e| file_failure("file_transfer_finish", e))?;
        ensure!(
            current.as_ref().and_then(|(_, v)| v.as_deref()) == snapshot.version.as_deref(),
            "SFTP_CONFLICT"
        );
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

pub(super) async fn transfer_cancel(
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
        let mut lease = checkout_sftp(state, actor, &snapshot.host_id)
            .await
            .map_err(|e| file_failure("file_transfer_cancel", e))?;
        let res = lease
            .client()
            .delete(snapshot.temp_path.as_deref().ok_or_else(invalid)?)
            .await;
        lease.finish_result(&res).await;
        match res {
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

pub(super) async fn transfer_snapshot(
    state: &Shared,
    actor: &Actor,
    id: &str,
) -> Result<FileTransfer> {
    let w = state.lock().await;
    let transfer = w.transfers.get(id).ok_or_else(|| anyhow!("NOT_FOUND"))?;
    ensure!(
        actor.can_host(&transfer.host_id) && actor.write,
        "FORBIDDEN"
    );
    Ok(transfer.clone())
}

pub(super) fn transfer_progress(
    id: &str,
    transfer: &FileTransfer,
    already_confirmed: bool,
) -> Value {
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

pub(super) fn transfer_hash(req: &Value, field: &str) -> Result<Option<String>> {
    let Some(raw) = req.get(field).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let value = raw.as_str().ok_or_else(invalid)?;
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "INVALID_ARGUMENT"
    );
    Ok(Some(value.to_ascii_lowercase()))
}

pub(super) fn transfer_temp_path(path: &str, id: &str) -> String {
    path.rsplit_once('/').map_or_else(
        || format!(".nyoru-{id}.part"),
        |(dir, _)| format!("{dir}/.nyoru-{id}.part"),
    )
}

pub(super) fn range_covered(ranges: &[(u64, u64)], start: u64, end: u64) -> bool {
    ranges
        .iter()
        .any(|(left, right)| *left <= start && *right >= end)
}

pub(super) fn add_range(ranges: &mut Vec<(u64, u64)>, start: u64, end: u64) {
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

pub(super) fn ranges_complete(ranges: &[(u64, u64)], size: u64) -> bool {
    size == 0
        || ranges
            .iter()
            .any(|(start, end)| *start == 0 && *end >= size)
}

/// 文件 op 的路径校验：允许 POSIX 绝对路径（/path/...）与相对路径，
/// 拒绝 ".." 路段、反斜杠、NUL 与 Windows 盘符，防止路径遍历逃逸。
pub(super) fn checked_path(path: &str) -> Result<&str> {
    ensure!(!path.is_empty() && !path.contains('\0'), "INVALID_ARGUMENT");
    ensure!(!path.contains('\\'), "INVALID_ARGUMENT");
    let bytes = path.as_bytes();
    let windows_drive = bytes.len() >= 2
        && bytes[1] == b':'
        && (bytes[0].is_ascii_alphabetic() || matches!(bytes[0], b'\\' | b'/'));
    ensure!(!windows_drive, "INVALID_ARGUMENT");
    ensure!(
        !path.split('/').any(|segment| segment == ".."),
        "INVALID_ARGUMENT"
    );
    Ok(path)
}

/// Pre-submit failures keep the exec classification. A definitive remote
/// answer keeps its SFTP code; anything else is unknown after a write.
pub(super) fn file_failure(op: &str, e: anyhow::Error) -> anyhow::Error {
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
        "file_write"
            | "file_mkdir"
            | "file_rename"
            | "file_delete"
            | "file_upload"
            | "file_transfer_chunk"
            | "file_transfer_finish"
            | "file_transfer_cancel"
    ) {
        anyhow::anyhow!("RESULT_UNKNOWN")
    } else {
        anyhow::anyhow!("SSH_FAILED")
    }
}
