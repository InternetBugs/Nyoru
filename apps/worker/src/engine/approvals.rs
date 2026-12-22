//! owner 逐项审批面。
use super::*;

/// owner 审批面：列出待审批项，或对一项做出批准/拒绝决定。批准在执行前
/// 重验授权指纹与目标，任何失配按 STALE 落账而不执行；拒绝直接落账。
pub(super) async fn approvals(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    op: &str,
    clock: Instant,
) -> Result<Value> {
    let mut w = state.lock().await;
    if op == "approval_list" {
        return Ok(json!({"items": w.catalog.store.approval_list()?}));
    }
    // request_id 这里是 owner 面的复合编号 "agent/request"。
    let id = req["request_id"].as_str().ok_or_else(crate::invalid)?;
    ensure!(
        !id.is_empty() && id.len() <= 200 && id.contains('/'),
        "INVALID_ARGUMENT"
    );
    let decision = text_field(req, "decision", 8)?;
    ensure!(matches!(decision, "approve" | "deny"), "INVALID_ARGUMENT");
    let item = w
        .catalog
        .store
        .approval_fetch(id)?
        .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?;
    // 幂等：已决项直接重放首次决定，不重复执行。
    if item.status != "pending" {
        return decided(&item);
    }
    if item.expires <= crate::unix() {
        let reply = safe_error(anyhow::anyhow!("APPROVAL_EXPIRED"));
        ensure!(
            w.catalog
                .store
                .approval_settle(&item.id, "expired", Some(&reply))?,
            "NOT_FOUND"
        );
        w.catalog.store.finish(&item.agent, &item.request, &reply)?;
        bail!("APPROVAL_EXPIRED");
    }
    if decision == "deny" {
        let reply = safe_error(anyhow::anyhow!("APPROVAL_DENIED"));
        ensure!(
            w.catalog
                .store
                .approval_settle(&item.id, "denied", Some(&reply))?,
            "NOT_FOUND"
        );
        w.catalog.store.finish(&item.agent, &item.request, &reply)?;
        w.catalog
            .store
            .audit(&actor.id, "approval_deny", &item.id)?;
        return Ok(json!({"request_id": &item.request, "denied": true}));
    }
    // 占位防并发重复执行：待决才能置为 approved，此后重取得到 RESULT_UNKNOWN。
    ensure!(
        w.catalog
            .store
            .approval_settle(&item.id, "approved", None)?,
        "NOT_FOUND"
    );
    // 执行前重验：授权指纹、授权有效性、目标主机与会话。
    let fp = w.catalog.store.grant_fingerprint(&item.agent)?;
    if fp.as_deref() != Some(item.fp.as_str()) {
        return Err(settle_stale(&mut w, &item));
    }
    let agent = match w.catalog.store.agent_actor(&item.agent) {
        Ok(agent) => agent,
        Err(_) => return Err(settle_stale(&mut w, &item)),
    };
    if let Some(host) = item.host_id.as_deref() {
        if w.catalog.store.host(host).is_err() {
            return Err(settle_stale(&mut w, &item));
        }
    }
    if let Some(session) = item.session_id.as_deref() {
        if !w
            .sessions
            .iter()
            .any(|s| s.id == session && s.can_view(&agent))
        {
            return Err(settle_stale(&mut w, &item));
        }
    }
    let inner: Value =
        serde_json::from_str(&item.snapshot).map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let result = if matches!(
        item.op.as_str(),
        "open"
            | "exec"
            | "file_write"
            | "file_mkdir"
            | "file_rename"
            | "file_delete"
            | "file_upload"
            | "file_transfer_start"
            | "file_transfer_chunk"
            | "file_transfer_finish"
            | "file_transfer_cancel"
            | "branch"
    ) {
        w.in_flight += 1;
        drop(w);
        let value = outside(
            state,
            &agent,
            &inner,
            &item.op,
            clock,
            &Reauth::Approval {
                agent: &item.agent,
                fp: &item.fp,
            },
        )
        .await;
        w = state.lock().await;
        w.in_flight -= 1;
        value
    } else {
        w.local(&agent, &inner, &item.op, now(clock)).await
    };
    let reply = match result {
        Ok(v) => ok(v),
        Err(e) => safe_error(e),
    };
    w.catalog.store.approval_store_result(&item.id, &reply)?;
    w.catalog.store.finish(&item.agent, &item.request, &reply)?;
    if reply["ok"] == true && !matches!(item.op.as_str(), "input" | "resize") {
        let target = inner["session_id"]
            .as_str()
            .or(inner["host_id"].as_str())
            .or(reply["data"]["id"].as_str())
            .or(reply["data"]["session_id"].as_str())
            .unwrap_or_default();
        w.catalog.store.audit(&item.agent, &item.op, target)?;
    }
    w.catalog
        .store
        .audit(&actor.id, "approval_approve", &item.id)?;
    let code = reply["code"]
        .as_str()
        .unwrap_or("SERVICE_ERROR")
        .to_string();
    if reply["ok"] == true {
        Ok(reply["data"].clone())
    } else {
        bail!(code)
    }
}

/// 已决项的幂等重放：与首次决定同形。
pub(super) fn decided(item: &Approval) -> Result<Value> {
    match item.status.as_str() {
        "denied" => Ok(json!({"request_id": &item.request, "denied": true})),
        "approved" => {
            let Some(raw) = item.result.as_ref() else {
                bail!("RESULT_UNKNOWN")
            };
            let reply: Value =
                serde_json::from_str(raw).map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
            let code = reply["code"]
                .as_str()
                .unwrap_or("SERVICE_ERROR")
                .to_string();
            if reply["ok"] == true {
                Ok(reply["data"].clone())
            } else {
                bail!(code)
            }
        }
        "stale" => bail!("APPROVAL_STALE"),
        _ => bail!("APPROVAL_EXPIRED"),
    }
}

/// STALE 落账：授权或目标已变化，不执行原操作。
pub(super) fn settle_stale(w: &mut Workspace, item: &Approval) -> anyhow::Error {
    let reply = safe_error(anyhow::anyhow!("APPROVAL_STALE"));
    let _ = w
        .catalog
        .store
        .approval_mark(&item.id, "stale", Some(&reply));
    let _ = w.catalog.store.finish(&item.agent, &item.request, &reply);
    anyhow::anyhow!("APPROVAL_STALE")
}
