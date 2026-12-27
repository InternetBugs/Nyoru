//! A listener owns one sampler. Public requests can only read its redacted snapshot.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::{sync::RwLock, task::JoinSet, time::Instant};

pub(crate) type PublicStatus = RwLock<Option<Value>>;
const FIELDS: [&str; 7] = [
    "cpu_percent",
    "mem_used_mb",
    "mem_total_mb",
    "disk_used_gb",
    "disk_total_gb",
    "net_rx_kb",
    "net_tx_kb",
];

pub(super) async fn read(Extension(public): Extension<Arc<PublicStatus>>, uri: Uri) -> Response {
    let snapshot = public.read().await;
    let Some(data) = snapshot.as_ref() else {
        return fail(StatusCode::NOT_FOUND, "NOT_FOUND", "Resource not found");
    };
    // The headless build has no Vite dependency.
    match uri.path() {
        "/status" => (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            include_str!("status.html"),
        )
            .into_response(),
        "/status.js" => (
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            include_str!("status.js"),
        )
            .into_response(),
        _ => Json(data).into_response(),
    }
}

fn unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn reading(label: &Value, reply: &Value) -> Value {
    let data = &reply["data"];
    if reply["ok"] != true || !FIELDS.iter().any(|field| data[*field].is_number()) {
        return json!({"name":label,"status":"unavailable"});
    }
    let mut result = json!({"name":label,"status":"online","sampled_at":unix()});
    for field in FIELDS {
        result[field] = if data[field].is_number() {
            data[field].clone()
        } else {
            Value::Null
        };
    }
    result
}

pub(super) async fn monitor(relay: Arc<Relay>, public: Arc<PublicStatus>) {
    let mut previous = Value::Null;
    loop {
        let config = timeout(
            Duration::from_secs(5),
            relay.call(json!({"op":"public_status_get"})),
        )
        .await
        .unwrap_or_default();
        if config["ok"] != true {
            *public.write().await = None;
            previous = Value::Null;
            tokio::time::sleep(Duration::from_secs(15)).await;
            continue;
        }
        let data = &config["data"];
        let hosts = data["hosts"].as_array().filter(|items| !items.is_empty());
        let Some(hosts) = hosts.filter(|_| data["enabled"] == true) else {
            *public.write().await = None;
            return;
        };
        let interval = data["interval_seconds"]
            .as_u64()
            .unwrap_or(30)
            .clamp(15, 3600);
        let next = Instant::now() + Duration::from_secs(interval);
        if previous != *data {
            let pending: Vec<_> = hosts
                .iter()
                .map(|host| json!({"name":host["label"],"status":"pending"}))
                .collect();
            *public.write().await = Some(json!({
                "enabled":true, "interval_seconds":interval, "generated_at":unix(), "hosts":pending
            }));
            previous = data.clone();
        }
        sample_hosts(&relay, &public, hosts).await;
        tokio::time::sleep_until(next).await;
    }
}

async fn sample_hosts(relay: &Arc<Relay>, public: &PublicStatus, hosts: &[Value]) {
    let mut pending = hosts.iter().enumerate();
    let mut tasks = JoinSet::new();
    loop {
        while tasks.len() < 4 {
            let Some((index, host)) = pending.next() else {
                break;
            };
            let relay = relay.clone();
            let request = json!({"op":"resources","host_id":host["host_id"],"summary_only":true});
            tasks.spawn(async move {
                let result = timeout(Duration::from_secs(12), relay.call(request)).await;
                (index, result.unwrap_or_default())
            });
        }
        let Some(result) = tasks.join_next().await else {
            break;
        };
        if let Ok((index, reply)) = result {
            let mut snapshot = public.write().await;
            if let Some(data) = snapshot.as_mut() {
                data["hosts"][index] = reading(&hosts[index]["label"], &reply);
                data["generated_at"] = json!(unix());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_readings_contain_only_numeric_resource_fields() {
        let reply = ok(json!({
            "cpu_percent": 3, "net_rx_kb": "secret", "username":"owner", "host_id":"internal",
            "extended":{"procs":[{"name":"private"}]}
        }));
        let mut result = reading(&json!("edge"), &reply);
        assert!(result["sampled_at"].is_u64());
        result.as_object_mut().unwrap().remove("sampled_at");
        assert_eq!(
            result,
            json!({
                "name":"edge","status":"online","cpu_percent":3,"mem_used_mb":null,
                "mem_total_mb":null,"disk_used_gb":null,"disk_total_gb":null,"net_rx_kb":null,"net_tx_kb":null
            })
        );
        for reply in [
            ok(json!({"cpu_percent":null})),
            error("FORBIDDEN", "secret"),
        ] {
            assert_eq!(
                reading(&json!("edge"), &reply),
                json!({"name":"edge","status":"unavailable"})
            );
        }
    }
}
