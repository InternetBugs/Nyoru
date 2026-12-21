use super::*;

// Circle members may drive shared personal shells. They have no access to local
// management, authentication, files, recording, or generic nested requests.
pub(crate) async fn circle_request(
    state: &Shared,
    peer: &str,
    mut req: Value,
    clock: Instant,
) -> Result<Value> {
    let mut w = state.lock().await;
    ensure!(w.circle.active(peer) && !w.stopping, "FORBIDDEN");
    let viewer = req
        .get("viewer")
        .filter(|v| !v.is_null())
        .map(as_id)
        .transpose()?
        .unwrap_or("cli");
    let actor = Actor {
        id: format!("circle@{peer}.{viewer}"),
        owner: true,
        local: false,
        write: true,
        approve: false,
        hosts: vec![],
    };
    req.as_object_mut().ok_or_else(invalid)?.remove("viewer");
    let op = as_id(&req["op"])?;
    ensure!(
        matches!(
            op,
            "whoami"
                | "status"
                | "hosts"
                | "sessions"
                | "session"
                | "open"
                | "operation"
                | "observe"
                | "heartbeat"
                | "takeover"
                | "resize"
                | "input"
                | "close"
                | "claim"
                | "accept"
        ) && req["record"] != true,
        "FORBIDDEN"
    );
    if let Some(sid) = req["session_id"].as_str() {
        ensure!(
            w.sessions.iter().any(|s| s.id == sid && s.can_view(&actor)),
            "FORBIDDEN"
        );
    }
    let request = if effect(op) {
        let id = as_id(&req["request_id"])?;
        if let Some(status) = w.catalog.store.reserve(&actor.id, id, &req)? {
            if let Some((_, _, value)) = w
                .receipts
                .iter()
                .rev()
                .find(|(a, i, _)| a == &actor.id && i == id)
            {
                if let Some(sid) = value["data"]["session_id"].as_str() {
                    ensure!(
                        w.sessions.iter().any(|s| s.id == sid && s.can_view(&actor)),
                        "FORBIDDEN"
                    );
                }
                return Ok(value.clone());
            }
            bail!(status);
        }
        Some(id)
    } else {
        None
    };
    let result = if op == "open" {
        w.in_flight += 1;
        drop(w);
        let result = outside(state, &actor, &req, op, clock, &Reauth::Circle { id: peer }).await;
        w = state.lock().await;
        w.in_flight -= 1;
        result
    } else {
        w.local(&actor, &req, op, now(clock)).await
    };
    let reply = result.map(ok).unwrap_or_else(safe_error);
    if let Some(id) = request {
        w.complete(&actor, op, &req, id, &reply)?;
    }
    Ok(reply)
}
