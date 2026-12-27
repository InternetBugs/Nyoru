//! A listener owns one sampler. Public requests can only read its redacted snapshot.
use super::*;
use tokio::sync::RwLock;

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

fn reading(label: &Value, row: &Value) -> Value {
    let data = &row["sample"];
    if row["status"] == "pending" {
        return json!({"name":label,"status":"pending"});
    }
    if row["status"] != "online" || !FIELDS.iter().any(|field| data[*field].is_number()) {
        return json!({"name":label,"status":"unavailable"});
    }
    let mut result = json!({"name":label,"status":"online","sampled_at":row["sampled_at"].as_u64()});
    for field in FIELDS {
        if data[field].is_number() {
            result[field] = data[field].clone();
        } else {
            result[field] = Value::Null;
        }
    }
    result
}

// Only the Worker opens SSH connections. The gateway copies approved fields from its cache.
pub(super) async fn refresh(relay: &Relay, public: &PublicStatus) -> bool {
    // Serialize refreshes so a delayed snapshot cannot undo a revocation.
    let mut current = public.write().await;
    let result = timeout(Duration::from_secs(3), relay.call(json!({"op":"public_status_snapshot"}))).await.unwrap_or_default();
    let config = &result["data"];
    let Some(rows) = config["hosts"].as_array() else {
        *current = None;
        return result["ok"] != true;
    };
    let hosts: Vec<_> = rows.iter().map(|row| reading(&row["label"], &row["reading"])).collect();
    let updated = hosts.iter().filter_map(|row| row["sampled_at"].as_u64()).max();
    *current = Some(json!({"enabled":true,"interval_seconds":config["interval_seconds"],"generated_at":updated,"hosts":hosts}));
    true
}

pub(super) async fn monitor(relay: Arc<Relay>, public: Arc<PublicStatus>) {
    while refresh(&relay, &public).await {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_readings_contain_only_numeric_resource_fields() {
        let reply = json!({"status":"online","sampled_at":123,"sample":{
            "cpu_percent": 3, "net_rx_kb": "secret", "username":"owner", "host_id":"internal",
            "extended":{"procs":[{"name":"private"}]}
        }});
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
            json!({"status":"online","sample":{"cpu_percent":null}}),
            error("FORBIDDEN", "secret"),
        ] {
            assert_eq!(
                reading(&json!("edge"), &reply),
                json!({"name":"edge","status":"unavailable"})
            );
        }
    }
}
