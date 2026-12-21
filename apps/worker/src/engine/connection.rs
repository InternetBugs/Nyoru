use super::*;
use nyoru_ssh::ConnectionStage;
use std::sync::Mutex as LogMutex;

// Desktop windows poll their own bounded, in-memory log while open is in flight.
// The SSH callback runs outside the workspace lock.
pub(super) struct ConnectionLog {
    viewer: String,
    id: String,
    start: Instant,
    entries: Arc<LogMutex<Vec<Value>>>,
}

impl Workspace {
    pub(super) fn start_log(
        &mut self,
        actor: &Actor,
        req: &Value,
    ) -> Result<impl FnMut(ConnectionStage) + use<>> {
        let start = Instant::now();
        let trace = if actor.local && actor.owner && req.get("connection_id").is_some() {
            let id = as_id(&req["connection_id"])?;
            self.connections
                .retain(|c| c.start.elapsed() < Duration::from_secs(120));
            while self.connections.len() >= 32 {
                self.connections.pop_front();
            }
            let entries = Arc::new(LogMutex::new(Vec::new()));
            self.connections.push_back(ConnectionLog {
                viewer: actor.id.clone(),
                id: id.to_owned(),
                start,
                entries: entries.clone(),
            });
            Some(entries)
        } else {
            None
        };
        Ok(move |stage| {
            let Some(trace) = &trace else { return };
            let (step, hop) = match stage {
                ConnectionStage::Jump(n) => ("jump", Some(n)),
                ConnectionStage::Handshake => ("handshake", None),
                ConnectionStage::Authenticate => ("authenticate", None),
                ConnectionStage::Terminal => ("terminal", None),
            };
            if let Ok(mut log) = trace.lock() {
                log.push(json!({"step": step, "hop": hop, "ms": start.elapsed().as_millis()}));
            }
        })
    }

    pub(super) fn connection_log(&self, actor: &Actor, req: &Value) -> Result<Value> {
        let id = as_id(&req["connection_id"])?;
        let current = self.connections.iter().rev().find(|c| {
            c.viewer == actor.id && c.id == id && c.start.elapsed() < Duration::from_secs(120)
        });
        let Some(current) = current else {
            return Ok(json!([]));
        };
        let entries = current
            .entries
            .lock()
            .map_err(|_| anyhow!("SERVICE_ERROR"))?;
        Ok(Value::Array(entries.clone()))
    }
}
