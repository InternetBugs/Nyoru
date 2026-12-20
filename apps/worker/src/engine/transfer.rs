//! 端口转发泵与分块文件传输。
use super::*;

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
            ensure!(
                current.as_ref().and_then(|(_, v)| v.as_deref()) == Some(expected),
                "SFTP_CONFLICT"
            );
        } else if current.is_some() {
            ensure!(overwrite, "SFTP_FILE_EXISTS");
        }
        if size == 0 {
            let config = state
                .lock()
                .await
                .catalog
                .config_for(actor, host_id, 80, 24)?;
            nyoru_ssh::file_write_chunk(config, &transfer_temp_path(&path, &id), 0, &[], None)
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
    let config = state
        .lock()
        .await
        .catalog
        .config_for(actor, &snapshot.host_id, 80, 24)?;
    let hash_path = snapshot.temp_path.as_deref().unwrap_or(&snapshot.path);
    let (size, digest, _) = nyoru_ssh::file_sha256(config, hash_path, TRANSFER_LIMIT)
        .await
        .map_err(|e| file_failure("file_transfer_finish", e))?;
    ensure!(
        size == snapshot.size && &digest == expected_hash,
        "TRANSFER_HASH_MISMATCH"
    );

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
            w.transfers
                .get_mut(id)
                .ok_or_else(|| anyhow!("NOT_FOUND"))?
                .committing = true;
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
        let config = state
            .lock()
            .await
            .catalog
            .config_for(actor, &snapshot.host_id, 80, 24)?;
        match nyoru_ssh::file_delete(config, snapshot.temp_path.as_deref().ok_or_else(invalid)?)
            .await
        {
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

/// 新增文件 op 的路径校验：必须是根内相对路径。拒绝 ".." 路段、
/// 绝对路径（POSIX 与 Windows 盘符），防止把请求映射到主机根的其他位置。
pub(super) fn checked_path(path: &str) -> Result<&str> {
    ensure!(
        !path.starts_with('/') && !path.starts_with('\\'),
        "INVALID_ARGUMENT"
    );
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
