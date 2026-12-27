//! One set of SSH readings per Worker, shared by every owner window and public alias.
use super::*;
use tokio::{sync::Semaphore, task::JoinHandle, time::timeout};

#[derive(Default)]
pub(super) struct Probe {
    started: Option<Instant>,
    task: Option<JoinHandle<()>>,
    reading: Value,
    history: VecDeque<Value>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

impl Probe {
    pub(super) fn refresh(&mut self) {
        if self.task.as_ref().is_none_or(JoinHandle::is_finished) {
            self.started = None;
        }
    }

    fn record(&mut self, result: Result<Value>) {
        let at = crate::unix();
        self.reading = match result {
            Ok(sample) if sample.as_object().is_some_and(|fields| fields.values().any(Value::is_number)) => {
                if self.history.len() == 18 {
                    self.history.pop_front();
                }
                self.history.push_back(sample["cpu_percent"].clone());
                json!({"status":"online", "sampled_at":at, "sample":sample})
            }
            Ok(_) => json!({"status":"unavailable", "code":"RESOURCES_FAILED", "sampled_at":at}),
            Err(error) => json!({"status":"unavailable", "code":safe_error(error)["code"], "sampled_at":at}),
        };
    }
}

fn blocked(catalog: &Catalog, host: &Host) -> Option<&'static str> {
    if host.fingerprint.is_empty() {
        return Some("unverified");
    }
    if !catalog.keys.contains_key(&host.id) || host.jump.iter().any(|id| !catalog.keys.contains_key(id)) {
        return Some("locked");
    }
    None
}

impl Workspace {
    fn current_probe(&self, host: &Host, paused: &HashSet<String>) -> Value {
        if paused.contains(&host.id) {
            return json!({"status":"disabled"});
        }
        if let Some(status) = blocked(&self.catalog, host) {
            return json!({"status":status});
        }
        let Some(probe) = self.probes.get(&host.id).filter(|p| !p.reading.is_null()) else {
            return json!({"status":"pending"});
        };
        probe.reading.clone()
    }

    pub(super) fn monitor_list(&self, public: bool) -> Result<Value> {
        let db = &self.catalog.store;
        let paused = db.paused_probes()?;
        if public {
            let config = db.public_status_get()?;
            if config["enabled"] != true {
                return Ok(Value::Null);
            }
            let mut rows = vec![];
            for entry in config["hosts"].as_array().ok_or_else(invalid)? {
                let id = as_id(&entry["host_id"])?;
                if !paused.contains(id) {
                    let reading = self.current_probe(&db.host(id)?, &paused);
                    rows.push(json!({"label":entry["label"],"reading":reading}));
                }
            }
            return Ok(json!({"interval_seconds":config["interval_seconds"],"hosts":rows}));
        }
        let mut rows = json!({});
        for host in db.list_hosts()? {
            let mut row = self.current_probe(&host, &paused);
            if row["status"] == "online" {
                row["history"] = json!(self.probes[&host.id].history);
            }
            rows[&host.id] = row;
        }
        Ok(rows)
    }
}

pub async fn run_monitor(state: Shared) {
    let slots = Arc::new(Semaphore::new(4));
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let mut w = state.lock().await;
        if w.stopping { return; }
        let db = &w.catalog.store;
        let (Ok(hosts), Ok(paused), Ok(config)) = (db.list_hosts(), db.paused_probes(), db.public_status_get()) else {
            continue;
        };
        let published: HashSet<_> = config["hosts"].as_array().into_iter().flatten()
            .filter_map(|host| host["host_id"].as_str()).collect();
        for host in hosts {
            let id = host.id.clone();
            if paused.contains(&id) || blocked(&w.catalog, &host).is_some() {
                w.probes.remove(&id);
                continue;
            }
            let interval = if config["enabled"] == true && published.contains(id.as_str()) {
                config["interval_seconds"].as_u64().unwrap_or(30)
            } else { 15 };
            let probe = w.probes.entry(id.clone()).or_default();
            if probe.task.as_ref().is_some_and(|task| !task.is_finished())
                || probe.started.is_some_and(|t| t.elapsed() < Duration::from_secs(interval)) {
                continue;
            }
            let state = state.clone();
            let slots = slots.clone();
            let started = Instant::now();
            probe.started = Some(started);
            probe.task = Some(tokio::spawn(async move {
                let Ok(_slot) = slots.acquire().await else { return };
                // Resolve credentials only once the slot is ours. A pause drops the task,
                // and a late reply can only update the exact probe that launched it.
                let chain = {
                    let w = state.lock().await;
                    if w.probes.get(&id).and_then(|p| p.started) != Some(started) { return; }
                    w.catalog.chain_for(&Actor::owner(), &id, 80, 24)
                };
                let result = match chain {
                    Ok(chain) => timeout(Duration::from_secs(12), sample_resources(chain)).await
                        .unwrap_or_else(|_| Err(anyhow!("SSH_TIMEOUT"))),
                    Err(error) => Err(error),
                };
                let mut w = state.lock().await;
                if let Some(probe) = w.probes.get_mut(&id).filter(|probe| probe.started == Some(started)) {
                    probe.record(result);
                }
            }));
        }
    }
}
