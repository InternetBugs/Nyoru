//! 请求分发：Agent 入口、权限裁决与外部操作执行。
use super::*;
use crate::store::logins::{SAVED, TEMPORARY};
use anyhow::Context;

#[cfg(feature = "mesh-fixture")]
pub fn agent_request(
    state: &Shared,
    token: String,
    request: Value,
    clock: Instant,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + '_>> {
    // Type erasure keeps the async TLS callback independent of local peer operations.
    let e = Envelope {
        token,
        request,
        worker_token: String::new(),
        web: true,
    };
    Box::pin(async move {
        dispatch(state, e, clock, true)
            .await
            .unwrap_or_else(safe_error)
    })
}
pub async fn process(state: &Shared, e: Envelope, clock: Instant) -> Result<Value> {
    dispatch(state, e, clock, false).await
}
pub(super) async fn dispatch(
    state: &Shared,
    e: Envelope,
    clock: Instant,
    from_peer: bool,
) -> Result<Value> {
    let req = &e.request;
    let op = as_id(&req["op"])?;
    let mut w = state.lock().await;
    let actor = w.catalog.store.authenticate(&e.token, e.web, req)?;
    // 扩展身份（Q43）：authenticate 后按 id 前缀识别，op 必须落在该扩展
    // 声明的 allowed_ops 边界内且扩展已启用。
    if !actor.owner && !actor.local && actor.id.starts_with("ext-") {
        w.catalog.store.extension_gate(&actor.id, op)?;
    }
    ensure!(!w.stopping, "WORKSPACE_BUSY");
    ensure!(!from_peer || (!actor.owner && !actor.local), "FORBIDDEN");
    let circle = op.starts_with("circle_");
    let peer = circle || (cfg!(feature = "mesh-fixture") && op.starts_with("peer_"));
    if peer {
        ensure!(actor.local && !from_peer, "FORBIDDEN");
    }
    // The target Worker authorizes and executes the inner request. Polling a
    // remote terminal must not journal every read on the viewing device.
    let remote_read = matches!(op, "peer_rpc" | "circle_rpc")
        && req["request"]["op"]
            .as_str()
            .is_some_and(|inner| !effect(inner));
    let id = if effect(op) && !remote_read {
        Some(as_id(&req["request_id"])?)
    } else {
        None
    };
    if let Some(id) = id {
        if let Some(status) = w.catalog.store.reserve(&actor.id, id, req)? {
            // 逐项审批的收据优先：待决重发 pending，已决重放登记结果。
            if let Some(reply) = w.catalog.store.approval_result(&actor.id, id)? {
                return Ok(reply);
            }
            if let Some((_, _, value)) = w
                .receipts
                .iter()
                .rev()
                .find(|(who, key, _)| who == &actor.id && key == id)
            {
                if value["ok"] == true {
                    if let Some(sid) = value["data"]["session_id"]
                        .as_str()
                        .or(req["session_id"].as_str())
                    {
                        ensure!(
                            w.sessions.iter().any(|s| s.id == sid && s.can_view(&actor)),
                            "FORBIDDEN"
                        );
                    }
                    if let Some(host) = req["host_id"].as_str() {
                        ensure!(actor.can_host(host), "FORBIDDEN");
                        w.catalog.store.host(host)?;
                    }
                }
                return Ok(value.clone());
            }
            bail!(status);
        }
        // 逐项审批模式：执行面写操作入队待审批，而不是直接执行。
        if actor.approve && APPROVAL_OPS.contains(&op) {
            return Ok(ok(w.enqueue(&actor, req, op, id)?));
        }
    }
    // Drop the database mutex before DNS, SSH handshake, remote exec or key derivation.
    let result = if matches!(op, "approval_list" | "approval_decide") {
        // 审批面只属于 owner，不经收据通道：决定幂等重放。
        ensure!(actor.owner, "FORBIDDEN");
        drop(w);
        let value = approvals(state, &actor, req, op, clock).await;
        w = state.lock().await;
        value
    } else if op == "wait" {
        // 等待期间不持有工作区锁，避免阻塞其他会话与请求。
        drop(w);
        let value = wait_output(state, &actor, req).await;
        w = state.lock().await;
        value
    } else if peer
        || matches!(
            op,
            "ssh_key_generate"
                | "ssh_key_import"
                | "probe"
                | "open"
                | "quick_open"
                | "auth_respond"
                | "exec"
                | "add_host"
                | "edit_host"
                | "unlock"
                | "file_list"
                | "file_read"
                | "file_write"
                | "file_mkdir"
                | "file_rename"
                | "file_delete"
                | "file_upload"
                | "file_download"
                | "file_transfer_start"
                | "file_transfer_chunk"
                | "file_transfer_status"
                | "file_transfer_finish"
                | "file_transfer_cancel"
                | "resources"
                | "branch"
                | "forward_add"
                | "forward_restore"
                | "reverse_add"
                | "dynamic_forward_add"
                | "backup_export"
                | "backup_restore"
        )
    {
        w.in_flight += 1;
        drop(w);
        let value = match op {
            _ if circle => crate::circle::handle(state, req, op).await,
            #[cfg(feature = "mesh-fixture")]
            _ if peer => crate::peer::handle(state, &actor, req, op, clock).await,
            _ => {
                outside(
                    state,
                    &actor,
                    req,
                    op,
                    clock,
                    &Reauth::Live {
                        token: &e.token,
                        web: e.web,
                    },
                )
                .await
            }
        };
        w = state.lock().await;
        w.in_flight -= 1;
        value
    } else {
        w.local(&actor, req, op, now(clock)).await
    };
    let reply = match result {
        Ok(v) => ok(v),
        Err(e) => safe_error(e),
    };
    if let Some(id) = id {
        w.complete(&actor, op, req, id, &reply)?;
    }
    Ok(reply)
}

/// 等待会话在 `after` 之后产生新输出、结束或超时。轮询间隔 100ms。
async fn wait_output(state: &Shared, actor: &Actor, req: &Value) -> Result<Value> {
    let sid = as_id(&req["session_id"])?;
    let after = req["after"].as_u64().ok_or_else(invalid)?;
    let timeout = req
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(10_000);
    ensure!(timeout <= 60_000, "INVALID_ARGUMENT");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout);
    loop {
        let ready = {
            let mut w = state.lock().await;
            let s = w
                .sessions
                .iter_mut()
                .find(|s| s.id == sid && s.can_view(actor))
                .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
            let changed = s.info(actor)["seq"].as_u64() != Some(after);
            let ended = s.ended();
            if changed || ended || tokio::time::Instant::now() >= deadline {
                let mut data = s.observe(actor, Some(after));
                data["changed"] = json!(changed);
                data["timed_out"] = json!(!changed && !ended);
                Some(data)
            } else {
                None
            }
        };
        if let Some(data) = ready {
            return Ok(data);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// 请求里的 jump 字段：有序 host_id 数组（自目标往前），至多 16 跳。
pub(super) fn jump_ids(req: &Value) -> Result<Vec<String>> {
    match req.get("jump") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(list)) => {
            ensure!(list.len() <= 16, "INVALID_ARGUMENT");
            list.iter().map(|v| Ok(as_id(v)?.to_owned())).collect()
        }
        _ => bail!("INVALID_ARGUMENT"),
    }
}
/// 连接顺序 = 逆序：jump 存储自目标往前，连接时先拨离本机最近的一跳。
pub(super) fn jump_connect_order(jump: &[String]) -> Vec<String> {
    jump.iter().rev().cloned().collect()
}

// 核对期间其他窗口可能修改主机，不能把旧地址的指纹写到新地址。
fn check_probed_target(req: &Value, host: &Host) -> Result<()> {
    if let Some(target) = req.get("probed_target") {
        let (address, port) = catalog::endpoint(target)?;
        ensure!(
            address == host.host && port == host.port && jump_ids(target)? == host.jump,
            "HOST_CHANGED"
        );
    }
    Ok(())
}

/// 沿某成员自己的跳板链下钻：命中 banned（目标或链上任一成员）即环。
pub(super) fn jump_visit(
    db: &Store,
    id: &str,
    banned: &HashSet<String>,
    walked: &mut HashSet<String>,
) -> Result<()> {
    for next in db.host(id).map_err(|_| anyhow!("INVALID_ARGUMENT"))?.jump {
        ensure!(!banned.contains(&next), "JUMP_CYCLE");
        if walked.insert(next.clone()) {
            jump_visit(db, &next, banned, walked)?;
        }
    }
    Ok(())
}
/// 跳板链校验：成员必须存在；重复、自指与成员链之间的任何交叉引用
/// 都构成环，拒为 JUMP_CYCLE。target 为目标 id；探测尚未入库的目标时
/// 传主机名——id 与主机名不可能撞车，等价于对目标环闭的哨兵。
pub(super) fn validate_jump(db: &Store, target: &str, jump: &[String]) -> Result<()> {
    let unique: HashSet<&String> = jump.iter().collect();
    ensure!(unique.len() == jump.len(), "JUMP_CYCLE");
    let banned: HashSet<String> = jump.iter().cloned().chain([target.to_owned()]).collect();
    for id in jump {
        ensure!(id != target, "JUMP_CYCLE");
        let mut walked = HashSet::from([id.clone()]);
        jump_visit(db, id, &banned, &mut walked)?;
    }
    Ok(())
}
pub(super) async fn outside(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    clock: Instant,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    ensure!(
        actor.local
            || matches!(
                op,
                "open"
                    | "exec"
                    | "file_list"
                    | "file_read"
                    | "file_write"
                    | "file_mkdir"
                    | "file_rename"
                    | "file_delete"
                    | "file_upload"
                    | "file_download"
                    | "file_transfer_start"
                    | "file_transfer_chunk"
                    | "file_transfer_status"
                    | "file_transfer_finish"
                    | "file_transfer_cancel"
                    | "resources"
                    | "branch"
                    | "forward_add"
                    | "reverse_add"
            ),
        "FORBIDDEN"
    );
    match op {
        "file_transfer_start"
        | "file_transfer_chunk"
        | "file_transfer_status"
        | "file_transfer_finish"
        | "file_transfer_cancel" => file_transfer(state, actor, req, op, reauth).await,
        // probe：无 jump 直连探测；有 jump 时沿链逐跳探测到目标，
        // 返回目标指纹与实际经过的路径（含跳板与目标）。
        "probe" => {
            let (host, port) = catalog::endpoint(req)?;
            let jump = jump_ids(req)?;
            let fingerprint = if jump.is_empty() {
                nyoru_ssh::probe(host, port).await.map_err(ssh_failure)?
            } else {
                let (hops, path) = {
                    let w = state.lock().await;
                    validate_jump(&w.catalog.store, host, &jump)?;
                    let hops = w.catalog.hops(actor, &jump_connect_order(&jump))?;
                    let mut path: Vec<Value> = vec![];
                    for id in jump_connect_order(&jump) {
                        if let Ok(h) = w.catalog.store.host(id.as_str()) {
                            path.push(json!({"host":h.host,"port":h.port}));
                        }
                    }
                    (hops, path)
                };
                let fp = nyoru_ssh::probe_chain(hops, host, port)
                    .await
                    .map_err(ssh_failure)?;
                let mut full = path;
                full.push(json!({"host":host,"port":port}));
                return Ok(json!({"fingerprint":fp,"path":full}));
            };
            Ok(json!({"fingerprint":fingerprint}))
        }
        "ssh_key_generate" | "ssh_key_import" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            ssh_keys::create(state, req, op).await
        }
        "add_host" => {
            let host = Host::from_request(req)?;
            ssh_keys::save_login(state, actor, req, host, None, reauth).await
        }
        "unlock" => {
            let id = as_id(&req["host_id"])?;
            let (mut host, link, revision) = {
                let w = state.lock().await;
                let store = &w.catalog.store;
                (
                    store.host(id)?,
                    store.host_key_id(id)?,
                    store.login_revision(id)?,
                )
            };
            ensure!(ssh_keys::selected(req)? == link.as_deref(), "HOST_CHANGED");
            let original = host.clone();
            check_probed_target(req, &host)?;
            // 首次核实后可随解锁补写。已保存的指纹只接受相同值。
            if let Some(fp) = req["fingerprint"].as_str().filter(|s| !s.is_empty()) {
                ensure!(
                    fp.starts_with("SHA256:") && fp.len() == 50,
                    "INVALID_ARGUMENT"
                );
                ensure!(
                    host.fingerprint.is_empty() || host.fingerprint == fp,
                    "FINGERPRINT_CHANGED"
                );
                if host.fingerprint.is_empty() {
                    host.fingerprint = fp.to_owned();
                }
            }
            let saved = revision.as_ref().is_some_and(|v| v.starts_with(SAVED));
            if req.get("save_credential").is_some() {
                ensure!(
                    !saved && !host.keychain && !host.protected && link.is_none(),
                    "HOST_CHANGED"
                );
                return ssh_keys::save_login(
                    state,
                    actor,
                    req,
                    host,
                    Some((&original, link, revision)),
                    reauth,
                )
                .await;
            }
            let cred = if saved {
                let login = state
                    .lock()
                    .await
                    .catalog
                    .store
                    .saved_login(id)?
                    .context("HOST_CHANGED")?;
                login.open(id)?
            } else if host.keychain {
                let bytes =
                    nyoru_vault::platform_load(id)?.ok_or_else(|| anyhow!("KEYCHAIN_MISSING"))?;
                let cred: Credentials =
                    serde_json::from_slice(&bytes).map_err(|_| anyhow!("KEYCHAIN_INVALID"))?;
                catalog::validate_credential(&cred).map_err(|_| anyhow!("KEYCHAIN_INVALID"))?;
                cred
            } else if host.protected {
                let bytes = state.lock().await.catalog.store.sealed(id)?;
                catalog::unlock(
                    bytes,
                    Zeroizing::new(text_field(req, "vault_passphrase", 1024)?.to_owned()),
                )
                .await?
            } else {
                ssh_keys::resolve(state, req).await?
            };
            let mut w = state.lock().await;
            let db = &w.catalog.store;
            recheck(db, reauth, req)?;
            ensure!(
                db.host(id)? == original
                    && db.host_key_id(id)? == link
                    && db.login_revision(id)? == revision,
                "HOST_CHANGED"
            );
            if host.fingerprint != original.fingerprint {
                db.set_fingerprint(id, &host.fingerprint)?;
            }
            w.circle.credential_changed(id, &cred)?;
            w.catalog.keys.insert(id.to_string(), cred);
            w.sftp_pool.invalidate();
            let mut result = host.public(actor, true);
            if saved {
                result["saved_login"] = json!(true);
            }
            Ok(result)
        }
        "edit_host" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let (existing, link, revision) = {
                let w = state.lock().await;
                let store = &w.catalog.store;
                (
                    store.host(id)?,
                    store.host_key_id(id)?,
                    store.login_revision(id)?,
                )
            };
            check_probed_target(req, &existing)?;
            let name = match req["name"].as_str() {
                Some(s) if !s.trim().is_empty() => {
                    ensure!(s.len() <= 96, "INVALID_ARGUMENT");
                    s.trim().to_owned()
                }
                _ => existing.name.clone(),
            };
            let (host_addr, port) = if req.get("host").is_some() || req.get("port").is_some() {
                let addr = req["host"].as_str().unwrap_or(&existing.host);
                catalog::validate_endpoint_host(addr)?;
                let p = match req.get("port") {
                    None | Some(Value::Null) => existing.port,
                    Some(v) => {
                        let n = v.as_u64().ok_or_else(invalid)?;
                        ensure!((1..=65535).contains(&n), "INVALID_ARGUMENT");
                        n as u16
                    }
                };
                (addr.to_owned(), p)
            } else {
                (existing.host.clone(), existing.port)
            };
            let username = match req["username"].as_str() {
                Some(s) if !s.trim().is_empty() => {
                    ensure!(s.len() <= 128, "INVALID_ARGUMENT");
                    s.trim().to_owned()
                }
                _ => existing.username.clone(),
            };
            let tags = match req.get("tags") {
                None | Some(Value::Null) => existing.tags.clone(),
                Some(v) => catalog::tags_list(v)?,
            };
            let group = match req.get("group") {
                None => existing.group.clone(),
                Some(Value::Null) => None,
                Some(v) if v.as_str().is_some_and(|name| name.trim().is_empty()) => None,
                Some(v) => Some(catalog::group_name(v)?.to_owned()),
            };
            let jump = if req.get("jump").is_some() {
                jump_ids(req)?
            } else {
                existing.jump.clone()
            };
            let fingerprint = match req["fingerprint"].as_str().filter(|s| !s.is_empty()) {
                Some(fp) => {
                    ensure!(
                        fp.starts_with("SHA256:") && fp.len() == 50,
                        "INVALID_ARGUMENT"
                    );
                    ensure!(
                        existing.fingerprint.is_empty() || existing.fingerprint == fp,
                        "FINGERPRINT_CHANGED"
                    );
                    fp.to_owned()
                }
                None => existing.fingerprint.clone(),
            };
            let mut updated = existing.clone();
            updated.name = name;
            updated.host = host_addr;
            updated.port = port;
            updated.username = username;
            updated.tags = tags;
            updated.group = group;
            updated.jump = jump;
            updated.fingerprint = fingerprint;
            if !req["auth"].is_null() {
                return ssh_keys::save_login(
                    state,
                    actor,
                    req,
                    updated,
                    Some((&existing, link, revision)),
                    reauth,
                )
                .await;
            }
            let w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            ensure!(w.catalog.store.host(id)? == existing, "HOST_CHANGED");
            validate_jump(&w.catalog.store, &updated.id, &updated.jump)?;
            let saved = w.catalog.store.update_host(&updated)?;
            w.sftp_pool.invalidate();
            let unlocked = w.catalog.keys.contains_key(&saved.id);
            let mut result = saved.public(actor, unlocked);
            if w.catalog
                .store
                .login_revision(id)?
                .is_some_and(|v| v.starts_with(SAVED))
            {
                result["saved_login"] = json!(true);
            }
            Ok(result)
        }
        "quick_open" => {
            ensure!(actor.owner && actor.local && actor.write, "FORBIDDEN");
            let (host_addr, port) = catalog::endpoint(req)?;
            let username = text_field(req, "username", 128)?;
            let fingerprint = text_field(req, "fingerprint", 100)?;
            ensure!(
                fingerprint.starts_with("SHA256:") && fingerprint.len() == 50,
                "INVALID_ARGUMENT"
            );
            let cred = ssh_keys::resolve(state, req).await?;
            let (cols, rows) = crate::session::size(req)?;
            let record = req["record"].as_bool().unwrap_or(false);
            let eph_host = Host {
                id: format!("eph-{}", Uuid::new_v4().simple()),
                name: format!("{username}@{host_addr}"),
                host: host_addr.to_owned(),
                port,
                username: username.to_owned(),
                fingerprint: fingerprint.to_owned(),
                tags: String::new(),
                protected: false,
                keychain: false,
                group: None,
                jump: vec![],
            };
            let cfg = eph_host.ssh(&cred, cols, rows)?;
            let progress = state.lock().await.start_log(actor, req)?;
            let outcome = nyoru_ssh::connect_with_progress(vec![cfg], progress)
                .await
                .map_err(ssh_failure)?;
            match outcome {
                nyoru_ssh::ConnectOutcome::Connected(shell) => {
                    let mut w = state.lock().await;
                    recheck(&w.catalog.store, reauth, req)?;
                    let mut session =
                        Session::live(shell, &eph_host, actor, cols, rows, now(clock));
                    if record {
                        let home = w.home.clone();
                        session.start_recording(&home)?;
                    }
                    w.add(session, actor)
                }
                nyoru_ssh::ConnectOutcome::Prompt {
                    pending,
                    name,
                    instructions,
                    prompts,
                } => {
                    let mut w = state.lock().await;
                    w.pending_auth
                        .retain(|_, (t, _, _, _)| t.elapsed() < Duration::from_secs(90));
                    let cid = Uuid::new_v4().simple().to_string();
                    w.pending_auth
                        .insert(cid.clone(), (Instant::now(), eph_host, pending, record));
                    Ok(json!({
                        "auth_pending": true,
                        "challenge_id": cid,
                        "name": name,
                        "instructions": instructions,
                        "prompts": prompts.into_iter().map(|p| json!({"prompt": p.prompt, "echo": p.echo})).collect::<Vec<_>>(),
                    }))
                }
            }
        }
        "auth_respond" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let cid = as_id(&req["challenge_id"])?;
            let responses: Vec<String> = req["responses"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
                .collect::<Result<_>>()?;
            ensure!(responses.len() <= 16, "INVALID_ARGUMENT");
            let (started, host, pending, record) = {
                let mut w = state.lock().await;
                w.pending_auth
                    .retain(|_, (t, _, _, _)| t.elapsed() < Duration::from_secs(90));
                w.pending_auth
                    .remove(cid)
                    .ok_or_else(|| anyhow!("CHALLENGE_EXPIRED"))?
            };
            if started.elapsed() >= Duration::from_secs(90) {
                bail!("CHALLENGE_EXPIRED");
            }
            let progress = state.lock().await.start_log(actor, req)?;
            let outcome = nyoru_ssh::respond_with_progress(pending, responses, progress)
                .await
                .map_err(ssh_failure)?;
            match outcome {
                nyoru_ssh::ConnectOutcome::Connected(shell) => {
                    let mut w = state.lock().await;
                    recheck(&w.catalog.store, reauth, req)?;
                    let mut session = Session::live(shell, &host, actor, 80, 24, now(clock));
                    if record {
                        let home = w.home.clone();
                        session.start_recording(&home)?;
                    }
                    w.add(session, actor)
                }
                nyoru_ssh::ConnectOutcome::Prompt {
                    pending,
                    name,
                    instructions,
                    prompts,
                } => {
                    let mut w = state.lock().await;
                    let cid = Uuid::new_v4().simple().to_string();
                    w.pending_auth
                        .insert(cid.clone(), (Instant::now(), host, pending, record));
                    Ok(json!({
                        "auth_pending": true,
                        "challenge_id": cid,
                        "name": name,
                        "instructions": instructions,
                        "prompts": prompts.into_iter().map(|p| json!({"prompt": p.prompt, "echo": p.echo})).collect::<Vec<_>>(),
                    }))
                }
            }
        }
        "open" | "exec" => {
            let id = as_id(&req["host_id"])?;
            // 录像（Q41/Q12）：默认不录，仅 owner 可在 open 时开录。
            let record = req["record"].as_bool().unwrap_or(false);
            ensure!(!record || actor.owner, "FORBIDDEN");
            let chain = state.lock().await.catalog.chain(actor, req)?;
            if op == "exec" {
                let cmd = text_field(req, "command", 65536)?;
                let result = nyoru_ssh::exec_chain(chain, cmd).await.map_err(|e| {
                    if e.is::<nyoru_ssh::BeforeExec>() {
                        ssh_failure(e)
                    } else {
                        anyhow::anyhow!("RESULT_UNKNOWN")
                    }
                })?;
                recheck(&state.lock().await.catalog.store, reauth, req)?;
                return Ok(
                    json!({"stdout":result.stdout,"stderr":result.stderr,"exit_code":result.exit_code}),
                );
            }
            let (cols, rows) = chain.last().map(|c| (c.cols, c.rows)).unwrap_or((80, 24));
            let progress = state.lock().await.start_log(actor, req)?;
            let outcome = nyoru_ssh::connect_with_progress(chain, progress)
                .await
                .map_err(ssh_failure)?;
            match outcome {
                nyoru_ssh::ConnectOutcome::Connected(shell) => {
                    let mut w = state.lock().await;
                    recheck(&w.catalog.store, reauth, req)?;
                    let host = w.catalog.store.host(id)?;
                    let mut session = Session::live(shell, &host, actor, cols, rows, now(clock));
                    if record {
                        let home = w.home.clone();
                        session.start_recording(&home)?;
                    }
                    w.add(session, actor)
                }
                nyoru_ssh::ConnectOutcome::Prompt {
                    pending,
                    name,
                    instructions,
                    prompts,
                } => {
                    let mut w = state.lock().await;
                    recheck(&w.catalog.store, reauth, req)?;
                    let host = w.catalog.store.host(id)?;
                    w.pending_auth
                        .retain(|_, (t, _, _, _)| t.elapsed() < Duration::from_secs(90));
                    let cid = Uuid::new_v4().simple().to_string();
                    w.pending_auth
                        .insert(cid.clone(), (Instant::now(), host, pending, record));
                    Ok(json!({
                        "auth_pending": true,
                        "challenge_id": cid,
                        "name": name,
                        "instructions": instructions,
                        "prompts": prompts.into_iter().map(|p| json!({"prompt": p.prompt, "echo": p.echo})).collect::<Vec<_>>(),
                    }))
                }
            }
        }
        // 分支：以父会话当前尺寸在同一主机上另开一条独立 SSH 连接，凭据
        // 沿用主机已解锁凭据；父会话与分支互不影响，血统双向可见。
        "branch" => {
            let sid = as_id(&req["session_id"])?;
            let (host_id, cols, rows) = {
                let w = state.lock().await;
                let s = w
                    .sessions
                    .iter()
                    .find(|s| s.id == sid && s.can_view(actor))
                    .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
                ensure!(actor.write, "FORBIDDEN");
                ensure!(s.is_remote(), "FORBIDDEN");
                ensure!(!s.ended(), "ENDED");
                (s.host.clone(), s.cols, s.rows)
            };
            let chain = state
                .lock()
                .await
                .catalog
                .chain_for(actor, &host_id, cols, rows)?;
            let shell = nyoru_ssh::connect_chain(chain).await.map_err(ssh_failure)?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let host = w.catalog.store.host(&host_id)?;
            let session = Session::branch(shell, &host, actor, cols, rows, now(clock), sid);
            let new_id = session.id.clone();
            if let Some(parent) = w.sessions.iter_mut().find(|p| p.id == sid) {
                parent.children.push(new_id);
            }
            w.add(session, actor)
        }
        // 资源采样是只读操作：单次无 PTY exec，整体失败报 RESOURCES_FAILED。
        "resources" => {
            let chain = state.lock().await.catalog.chain(actor, req)?;
            let result = match nyoru_ssh::exec_chain(chain, RESOURCES_COMMAND).await {
                Ok(result) if result.exit_code == Some(0) => result,
                Ok(_) => bail!("RESOURCES_FAILED"),
                // 采样命令只读可重试，不区分超时与断连。
                Err(e) if e.is::<nyoru_ssh::BeforeExec>() => return Err(ssh_failure(e)),
                Err(_) => bail!("RESOURCES_FAILED"),
            };
            recheck(&state.lock().await.catalog.store, reauth, req)?;
            let mut data = parse_resources(&result.stdout);
            // 多机仪表盘只需要基础数值，省去逐台探测进程和挂载点的第二次 SSH 连接。
            if req["summary_only"] == true {
                return Ok(data);
            }
            // Q34：辅助程序探测是尽力而为——连接、超时或解析失败都只是
            // 不加 extended，绝不让基础采样失败。
            if let Ok(chain) = state.lock().await.catalog.chain(actor, req) {
                if let Ok(Ok(helper)) = tokio::time::timeout(
                    HELPER_TIMEOUT,
                    nyoru_ssh::exec_chain(chain, HELPER_COMMAND),
                )
                .await
                {
                    if helper.exit_code == Some(0) {
                        if let Some(extended) = parse_extended(&helper.stdout) {
                            data["extended"] = extended;
                        }
                    }
                }
            }
            Ok(data)
        }
        "file_list" | "file_read" | "file_write" | "file_mkdir" | "file_rename" | "file_delete"
        | "file_upload" | "file_download" => {
            let host_id = as_id(&req["host_id"])?;
            let raw_path = text_field(req, "path", 4096)?;
            let path = checked_path(raw_path)?;
            let mut lease = checkout_sftp(state, actor, host_id)
                .await
                .map_err(|e| file_failure(op, e))?;
            let outcome: Result<Value> = match op {
                "file_mkdir" => lease
                    .client()
                    .mkdir(path)
                    .await
                    .map(|_| json!({"created": true})),
                "file_rename" => match checked_path(text_field(req, "to", 4096)?) {
                    Ok(to) => lease
                        .client()
                        .rename(path, to)
                        .await
                        .map(|_| json!({"renamed": true})),
                    Err(e) => {
                        lease.finish(true).await;
                        return Err(e);
                    }
                },
                "file_delete" => lease
                    .client()
                    .delete(path)
                    .await
                    .map(|_| json!({"deleted": true})),
                "file_upload" => {
                    let raw = match text_field(req, "content_b64", 3_000_000) {
                        Ok(r) => r,
                        Err(e) => {
                            lease.finish(true).await;
                            return Err(e);
                        }
                    };
                    let bytes = match BASE64.decode(raw) {
                        Ok(b) if b.len() <= 2 * 1024 * 1024 => b,
                        _ => {
                            lease.finish(true).await;
                            bail!("INVALID_ARGUMENT");
                        }
                    };
                    let expected = req["expected"].as_str();
                    lease
                        .client()
                        .write(path, &bytes, true, expected)
                        .await
                        .map(|_| json!({"written": bytes.len()}))
                }
                "file_download" => lease.client().read(path, 2 * 1024 * 1024).await.map(
                    |(data, _)| json!({"content_b64": BASE64.encode(&data), "size": data.len()}),
                ),
                "file_list" => lease.client().list(path).await.map(|entries| {
                    json!({"entries": entries
                        .iter()
                        .map(|e| json!({
                            "name": e.name,
                            "size": e.size,
                            "is_dir": e.is_dir,
                            "is_symlink": e.is_symlink,
                            "permissions": e.permissions,
                            "mtime": e.mtime,
                        }))
                        .collect::<Vec<_>>()})
                }),
                "file_read" => {
                    let max = req["max_bytes"]
                        .as_u64()
                        .unwrap_or(1024 * 1024)
                        .min(16 * 1024 * 1024);
                    lease
                        .client()
                        .read(path, max)
                        .await
                        .map(|(data, version)| json!({"data": BASE64.encode(&data), "size": data.len(), "version": version}))
                }
                _ => {
                    let raw = match text_field(req, "data", 1_500_000) {
                        Ok(r) => r,
                        Err(e) => {
                            lease.finish(true).await;
                            return Err(e);
                        }
                    };
                    let bytes = match BASE64.decode(raw) {
                        Ok(b) if b.len() <= 1024 * 1024 => b,
                        _ => {
                            lease.finish(true).await;
                            bail!("INVALID_ARGUMENT");
                        }
                    };
                    let overwrite = req["overwrite"].as_bool().unwrap_or(false);
                    let expected = req["expected_version"].as_str();
                    lease
                        .client()
                        .write(path, &bytes, overwrite, expected)
                        .await
                        .map(|_| json!({"path": path, "size": bytes.len()}))
                }
            };
            lease.finish_result(&outcome).await;
            let value = outcome.map_err(|e| file_failure(op, e))?;
            // The mutex was dropped for the whole network operation. Re-check the
            // actor before reporting, exactly like exec.
            recheck(&state.lock().await.catalog.store, reauth, req)?;
            Ok(value)
        }
        // 本地端口转发：owner 专属，占一条专用 SSH 连接（沿跳板链），
        // 监听 127.0.0.1 随机端口，数据双向透传。断开只影响该转发，
        // 不波及终端会话，也不让 worker 崩溃。
        "forward_add" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let target_host = text_field(req, "target_host", 253)?;
            ensure!(is_endpoint(&target_host), "INVALID_ARGUMENT");
            let target_port = req["target_port"].as_u64().unwrap_or(0);
            ensure!(matches!(target_port, 1..=65535), "INVALID_ARGUMENT");
            let requested_listen = req["listen_port"].as_u64().unwrap_or(0);
            ensure!(matches!(requested_listen, 0..=65535), "INVALID_ARGUMENT");
            {
                let w = state.lock().await;
                if w.forwards.iter().filter(|f| f.host_id == id).count() >= 16 {
                    bail!("LIMIT_REACHED");
                }
            }
            let chain = state.lock().await.catalog.chain_for(actor, id, 80, 24)?;
            let forwarder = nyoru_ssh::Forwarder::connect(chain)
                .await
                .map_err(ssh_failure)?;
            let listener = TcpListener::bind(("127.0.0.1", requested_listen as u16))
                .await
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?;
            let listen_port = listener
                .local_addr()
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?
                .port();
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            if w.forwards.iter().filter(|f| f.host_id == id).count() >= 16 {
                bail!("LIMIT_REACHED");
            }
            let fid = Uuid::new_v4().simple().to_string();
            w.catalog.store.forward_insert(
                &fid,
                id,
                &target_host,
                target_port as u16,
                listen_port,
            )?;
            let (tx, rx) = oneshot::channel::<()>();
            let shared = Arc::new(forwarder);
            let task = tokio::spawn(pump(
                listener,
                shared,
                target_host.to_owned(),
                target_port as u16,
                rx,
            ));
            w.forwards.push(ForwardEntry {
                id: fid.clone(),
                host_id: id.to_owned(),
                task,
                stop: tx,
            });
            Ok(json!({"id":fid,"listen_port":listen_port}))
        }
        "dynamic_forward_add" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let requested_listen = req["listen_port"].as_u64().unwrap_or(0);
            ensure!(matches!(requested_listen, 0..=65535), "INVALID_ARGUMENT");
            {
                let w = state.lock().await;
                if w.dynamic_forwards
                    .iter()
                    .filter(|f| f.host_id == id)
                    .count()
                    >= 8
                {
                    bail!("LIMIT_REACHED");
                }
            }
            let chain = state.lock().await.catalog.chain_for(actor, id, 80, 24)?;
            let forwarder = nyoru_ssh::Forwarder::connect(chain)
                .await
                .map_err(ssh_failure)?;
            let listener = TcpListener::bind(("127.0.0.1", requested_listen as u16))
                .await
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?;
            let listen_port = listener
                .local_addr()
                .map_err(|_| anyhow::anyhow!("FORWARD_BIND_FAILED"))?
                .port();
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let fid = Uuid::new_v4().simple().to_string();
            w.catalog
                .store
                .dynamic_forward_insert(&fid, id, listen_port)?;
            let (tx, rx) = oneshot::channel::<()>();
            let shared = Arc::new(forwarder);
            let task = tokio::spawn(pump_socks5(listener, shared, rx));
            w.dynamic_forwards.push(ForwardEntry {
                id: fid.clone(),
                host_id: id.to_owned(),
                task,
                stop: tx,
            });
            Ok(json!({"id":fid,"listen_port":listen_port}))
        }
        "forward_restore" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let host_id = as_id(&req["host_id"])?;
            let (local_rows, reverse_rows, dynamic_rows, live_l, live_r, live_d, chain) = {
                let w = state.lock().await;
                let chain = w.catalog.chain_for(actor, host_id, 80, 24)?;
                (
                    w.catalog.store.forward_list(host_id)?,
                    w.catalog.store.reverse_forward_list(Some(host_id))?,
                    w.catalog.store.dynamic_forward_list(Some(host_id))?,
                    w.forwards
                        .iter()
                        .map(|f| f.id.clone())
                        .collect::<HashSet<_>>(),
                    w.reverse_forwards
                        .iter()
                        .map(|f| f.id.clone())
                        .collect::<HashSet<_>>(),
                    w.dynamic_forwards
                        .iter()
                        .map(|f| f.id.clone())
                        .collect::<HashSet<_>>(),
                    chain,
                )
            };
            let _ = chain;
            let mut restored = 0usize;
            let mut failed = 0usize;
            for (fid, target_host, target_port, listen_port) in local_rows {
                if live_l.contains(&fid) {
                    continue;
                }
                let Ok(chain) = state.lock().await.catalog.chain_for(actor, host_id, 80, 24) else {
                    failed += 1;
                    continue;
                };
                let (Ok(forwarder), Ok(listener)) = (
                    nyoru_ssh::Forwarder::connect(chain).await,
                    TcpListener::bind(("127.0.0.1", listen_port)).await,
                ) else {
                    failed += 1;
                    continue;
                };
                let (tx, rx) = oneshot::channel::<()>();
                let task = tokio::spawn(pump(
                    listener,
                    Arc::new(forwarder),
                    target_host,
                    target_port,
                    rx,
                ));
                let mut w = state.lock().await;
                if !w.forwards.iter().any(|f| f.id == fid) {
                    w.forwards.push(ForwardEntry {
                        id: fid,
                        host_id: host_id.to_owned(),
                        task,
                        stop: tx,
                    });
                    restored += 1;
                } else {
                    let _ = tx.send(());
                }
            }
            for (rid, _, remote_port, local_port, _) in reverse_rows {
                if live_r.contains(&rid) {
                    continue;
                }
                let Ok(chain) = state.lock().await.catalog.chain_for(actor, host_id, 80, 24) else {
                    failed += 1;
                    continue;
                };
                let Ok(forwarder) = nyoru_ssh::Forwarder::connect_reverse(chain, local_port).await
                else {
                    failed += 1;
                    continue;
                };
                if forwarder.listen_remote(remote_port).await.is_err() {
                    failed += 1;
                    continue;
                }
                let (tx, rx) = oneshot::channel::<()>();
                let shared = Arc::new(forwarder);
                let task = tokio::spawn(async move {
                    let _ = rx.await;
                    shared.disconnect().await;
                });
                let mut w = state.lock().await;
                if !w.reverse_forwards.iter().any(|f| f.id == rid) {
                    w.reverse_forwards.push(ForwardEntry {
                        id: rid,
                        host_id: host_id.to_owned(),
                        task,
                        stop: tx,
                    });
                    restored += 1;
                } else {
                    let _ = tx.send(());
                }
            }
            for (did, _, listen_port, _) in dynamic_rows {
                if live_d.contains(&did) {
                    continue;
                }
                let Ok(chain) = state.lock().await.catalog.chain_for(actor, host_id, 80, 24) else {
                    failed += 1;
                    continue;
                };
                let (Ok(forwarder), Ok(listener)) = (
                    nyoru_ssh::Forwarder::connect(chain).await,
                    TcpListener::bind(("127.0.0.1", listen_port)).await,
                ) else {
                    failed += 1;
                    continue;
                };
                let (tx, rx) = oneshot::channel::<()>();
                let task = tokio::spawn(pump_socks5(listener, Arc::new(forwarder), rx));
                let mut w = state.lock().await;
                if !w.dynamic_forwards.iter().any(|f| f.id == did) {
                    w.dynamic_forwards.push(ForwardEntry {
                        id: did,
                        host_id: host_id.to_owned(),
                        task,
                        stop: tx,
                    });
                    restored += 1;
                } else {
                    let _ = tx.send(());
                }
            }
            Ok(json!({"restored": restored, "failed": failed}))
        }
        // 反向端口转发（-R）：owner 专属，占一条专用 SSH 连接。请求服务端
        // 监听 remote_port（0 表示由服务端分配），进来的连接转回本机
        // 127.0.0.1:local_port。同一主机同一 remote_port 已有活动监听时拒加。
        "reverse_add" => {
            ensure!(actor.owner && actor.write, "FORBIDDEN");
            let id = as_id(&req["host_id"])?;
            let remote_port = req["remote_port"].as_u64().unwrap_or(0);
            ensure!(matches!(remote_port, 0..=65535), "INVALID_ARGUMENT");
            let local_port = req["local_port"].as_u64().unwrap_or(0);
            ensure!(matches!(local_port, 1..=65535), "INVALID_ARGUMENT");
            {
                // 指定端口的重复申请在建链前就按 INVALID_ARGUMENT 拒绝；
                // 端口由服务端分配（0）时不会撞库。
                let w = state.lock().await;
                let live: HashSet<String> =
                    w.reverse_forwards.iter().map(|f| f.id.clone()).collect();
                ensure!(
                    remote_port == 0
                        || !w.catalog.store.reverse_forward_list(Some(id))?.iter().any(
                            |(rid, _, remote, _, _)| {
                                *remote == remote_port as u16 && live.contains(rid)
                            }
                        ),
                    "INVALID_ARGUMENT"
                );
            }
            let chain = state.lock().await.catalog.chain_for(actor, id, 80, 24)?;
            let forwarder = nyoru_ssh::Forwarder::connect_reverse(chain, local_port as u16)
                .await
                .map_err(ssh_failure)?;
            let bound = forwarder
                .listen_remote(remote_port as u16)
                .await
                .map_err(|_| anyhow::anyhow!("REVERSE_BIND_FAILED"))?;
            let mut w = state.lock().await;
            recheck(&w.catalog.store, reauth, req)?;
            let live: HashSet<String> = w.reverse_forwards.iter().map(|f| f.id.clone()).collect();
            let dup = w
                .catalog
                .store
                .reverse_forward_list(Some(id))?
                .iter()
                .any(|(rid, _, remote, _, _)| *remote == bound && live.contains(rid));
            ensure!(!dup, "INVALID_ARGUMENT");
            let fid = Uuid::new_v4().simple().to_string();
            w.catalog
                .store
                .reverse_forward_insert(&fid, id, bound, local_port as u16)?;
            let (tx, rx) = oneshot::channel::<()>();
            let shared = Arc::new(forwarder);
            // 反向转发没有本地监听循环：后台任务只等 stop 信号断开链路，
            // 服务端回开的通道由 SSH 层 handler 直接转回本机端口。
            let task = tokio::spawn(async move {
                let _ = rx.await;
                shared.disconnect().await;
            });
            w.reverse_forwards.push(ForwardEntry {
                id: fid.clone(),
                host_id: id.to_owned(),
                task,
                stop: tx,
            });
            Ok(json!({"id":fid,"remote_port":bound,"local_port":local_port}))
        }
        // ── Q64 独立加密备份：仅本机 owner（CLI/桌面）。web/agent 面在
        // 入口与 opening 校验双重结构性拒绝。备份口令加密备份文件本身，
        // 与保管口令互相独立。
        "backup_export" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            let passphrase = text_field(req, "passphrase", 1024)?;
            ensure!(passphrase.chars().count() >= 8, "INVALID_ARGUMENT");
            let dir = text_field(req, "dir", 4096)?;
            let keep = match req.get("keep") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let n = v.as_u64().ok_or_else(invalid)?;
                    ensure!((1..=1000).contains(&n), "INVALID_ARGUMENT");
                    Some(n as usize)
                }
            };
            let vault = req["vault_passphrase"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| Zeroizing::new(s.to_owned()));
            // 收集（持锁）：内存已解锁凭据优先；未解锁的密封主机留待锁外
            // 用保管口令临时解出，写完即弃，不做常驻。
            let (mut picked, sealed_hosts, keep) = {
                let w = state.lock().await;
                let keep = keep.unwrap_or(
                    w.catalog.store.backup_config()?["keep"]
                        .as_u64()
                        .unwrap_or(30) as usize,
                );
                let all = w.catalog.store.list_hosts()?;
                let mut picked: Vec<(Host, Option<crate::Credentials>)> = Vec::new();
                let mut sealed_hosts: Vec<(Host, Vec<u8>)> = Vec::new();
                match req.get("ids") {
                    None | Some(Value::Null) => {
                        let linked = w.catalog.store.host_keys()?;
                        let choices = w.catalog.store.login_revisions()?;
                        let mut skipped = false;
                        for h in all {
                            // Never include a one-time login or library key in a scheduled backup.
                            if linked.contains_key(&h.id)
                                || choices.get(&h.id).is_some_and(|v| v.starts_with(TEMPORARY))
                            {
                                skipped = true;
                                continue;
                            }
                            if let Some(cred) = w.catalog.keys.get(&h.id) {
                                picked.push((h, Some(cred.clone())));
                            } else if h.protected && vault.is_some() {
                                let sealed = w.catalog.store.sealed(&h.id)?;
                                sealed_hosts.push((h, sealed));
                            }
                            // 无凭据可取的主机不出现在备份里。
                        }
                        // Never rotate out a usable backup when every credential was skipped.
                        ensure!(
                            !skipped || !picked.is_empty() || !sealed_hosts.is_empty(),
                            "BACKUP_NO_CREDENTIALS"
                        );
                    }
                    Some(Value::Array(ids)) => {
                        ensure!(!ids.is_empty() && ids.len() <= 1000, "INVALID_ARGUMENT");
                        for v in ids {
                            let id = as_id(v)?;
                            let h = all
                                .iter()
                                .find(|h| h.id == id)
                                .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?;
                            if let Some(cred) = w.catalog.keys.get(id) {
                                picked.push((h.clone(), Some(cred.clone())));
                            } else if h.protected && vault.is_some() {
                                sealed_hosts.push((h.clone(), w.catalog.store.sealed(id)?));
                            } else {
                                bail!("CREDENTIAL_REQUIRED");
                            }
                        }
                    }
                    _ => bail!("INVALID_ARGUMENT"),
                }
                (picked, sealed_hosts, keep)
            };
            for (h, bytes) in sealed_hosts {
                let cred = catalog::unlock(bytes, vault.clone().unwrap()).await?;
                picked.push((h, Some(cred)));
            }
            let picked: Vec<(Host, crate::Credentials)> = picked
                .into_iter()
                .filter_map(|(h, c)| c.map(|c| (h, c)))
                .collect();
            let entries: Vec<Value> = picked
                .iter()
                .map(|(h, cred)| {
                    Ok(json!({
                        "id": h.id, "name": h.name, "host": h.host, "port": h.port,
                        "username": h.username, "fingerprint": h.fingerprint,
                        "secret": serde_json::to_value(cred)?,
                        "tags": h.tags, "group": h.group, "jump": h.jump,
                    }))
                })
                .collect::<Result<_>>()?;
            let payload = Zeroizing::new(serde_json::to_vec(&json!({
                "format": "nyoru-backup", "version": 1, "created": wall(), "entries": entries,
            }))?);
            ensure!(payload.len() <= 4 * 1024 * 1024, "LIMIT_REACHED");
            let bytes = backup_seal(&payload, passphrase)?;
            let path = backup_write(dir, &bytes, wall())?;
            // 目录滚动：按文件名（UTC 戳即时序）保留最近 keep 个备份。
            backup_retain(dir, keep);
            Ok(json!({"path": path.to_string_lossy(), "count": picked.len()}))
        }
        // ── Q64 恢复：解密备份并重新入库。条目保留原 id（跳板链按 id
        // 引用）；同名/同 id 条目按 DUPLICATE_ID 拒绝并继续其余；解密失败
        // 统一 BACKUP_DECRYPT。提供保管口令时重新密封，与 add_host 同语义。
        "backup_restore" => {
            ensure!(actor.owner && actor.local, "FORBIDDEN");
            let path = text_field(req, "path", 4096)?;
            let passphrase = text_field(req, "passphrase", 1024)?;
            ensure!(passphrase.chars().count() >= 8, "INVALID_ARGUMENT");
            let file = std::fs::read(path).map_err(|_| anyhow::anyhow!("NOT_FOUND"))?;
            ensure!(file.len() <= 8 * 1024 * 1024, "BACKUP_DECRYPT");
            let payload = backup_open(&file, passphrase)?;
            let payload: Value =
                serde_json::from_slice(&payload).map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
            ensure!(
                payload["format"] == "nyoru-backup"
                    && payload["version"].as_u64() == Some(BACKUP_VERSION as u64),
                "BACKUP_DECRYPT"
            );
            let list = payload["entries"]
                .as_array()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("BACKUP_DECRYPT"))?;
            ensure!(list.len() <= 1000, "INVALID_ARGUMENT");
            let wanted: Option<HashSet<String>> = match req.get("ids") {
                None | Some(Value::Null) => None,
                Some(Value::Array(ids)) => Some(
                    ids.iter()
                        .map(|v| Ok(as_id(v)?.to_owned()))
                        .collect::<Result<_>>()?,
                ),
                _ => bail!("INVALID_ARGUMENT"),
            };
            let vault = match req.get("vault_passphrase") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
                Some(Value::String(_)) => None,
                _ => bail!("INVALID_ARGUMENT"),
            };
            if let Some(pass) = vault {
                ensure!(pass.chars().count() >= 8, "INVALID_ARGUMENT");
            }
            // 自描述文件：任何缺字段/坏值都按文件损坏处理。
            let items: Vec<(Host, crate::Credentials)> =
                list.iter().map(backup_entry).collect::<Result<_>>()?;
            let mut rejected: Vec<Value> = Vec::new();
            let accepted: Vec<(Host, crate::Credentials)> = {
                let w = state.lock().await;
                let hosts = w.catalog.store.list_hosts()?;
                let existing_ids: HashSet<String> = hosts.iter().map(|h| h.id.clone()).collect();
                let existing_names: HashSet<String> =
                    hosts.iter().map(|h| h.name.clone()).collect();
                let batch_ids: HashSet<String> = items.iter().map(|(h, _)| h.id.clone()).collect();
                let mut seen_ids = HashSet::new();
                let mut seen_names = HashSet::new();
                let mut accepted = Vec::new();
                for (h, cred) in items {
                    if wanted.as_ref().is_some_and(|w| !w.contains(&h.id)) {
                        continue;
                    }
                    if existing_ids.contains(&h.id) || !seen_ids.insert(h.id.clone()) {
                        rejected.push(json!({"id":h.id,"error":"DUPLICATE_ID"}));
                        continue;
                    }
                    if existing_names.contains(&h.name) || !seen_names.insert(h.name.clone()) {
                        rejected.push(json!({"id":h.id,"error":"DUPLICATE_ID"}));
                        continue;
                    }
                    if !h
                        .jump
                        .iter()
                        .all(|m| existing_ids.contains(m) || batch_ids.contains(m.as_str()))
                    {
                        rejected.push(json!({"id":h.id,"error":"INVALID_ARGUMENT"}));
                        continue;
                    }
                    accepted.push((h, cred));
                }
                accepted
            };
            // 重新密封（有保管口令时）逐条在锁外完成。
            let mut restored: Vec<(Host, Option<Vec<u8>>, crate::Credentials)> = Vec::new();
            if let Some(pass) = vault {
                for (h, cred) in accepted {
                    let (c, blob) = catalog::seal(cred, Zeroizing::new(pass.to_owned())).await?;
                    restored.push((h, Some(blob), c));
                }
            } else {
                for (h, cred) in accepted {
                    restored.push((h, None, cred));
                }
            }
            let mut ids: Vec<String> = Vec::new();
            let mut jumps: Vec<String> = Vec::new();
            {
                let mut w = state.lock().await;
                for (mut host, blob, cred) in restored {
                    host.protected = blob.is_some();
                    if w.catalog
                        .store
                        .save_login(&host, None, None, blob, &cred, None)
                        .is_err()
                    {
                        // id 预检只放过新 id，这里只剩 forgotten 冲突。
                        rejected.push(json!({"id":host.id,"error":"PEER_CONFLICT"}));
                        continue;
                    }
                    w.circle.credential_changed(&host.id, &cred)?;
                    w.catalog.keys.insert(host.id.clone(), cred);
                    if !host.jump.is_empty() {
                        jumps.push(host.id.clone());
                    }
                    ids.push(host.id.clone());
                }
                // 全批入位后统一校验跳板链：跨批环在失败时拆链保留条目。
                for id in &jumps {
                    let h = w.catalog.store.host(id)?;
                    if validate_jump(&w.catalog.store, id, &h.jump).is_err() {
                        w.catalog.store.set_jump(id, &[])?;
                    }
                }
            }
            Ok(json!({"restored": ids, "rejected": rejected}))
        }
        _ => bail!("UNKNOWN_OPERATION"),
    }
}
