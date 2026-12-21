//! Replicate typed application records, never SQLite pages or local authentication
//! handles. Per-record version vectors distinguish concurrent edits from retries.
use super::*;
use crate::{Credentials, Host, catalog, engine::Workspace};
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

type Clock = BTreeMap<String, u64>;
type Rows = BTreeMap<String, Value>;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    version: Clock,
    value: Value,
}

fn dominates(a: &Clock, b: &Clock) -> bool {
    b.iter().all(|(id, n)| a.get(id).is_some_and(|k| k >= n))
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS circle_versions (
        item TEXT PRIMARY KEY, version TEXT NOT NULL, value TEXT NOT NULL, imported INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS circle_bin (
        item TEXT NOT NULL, digest TEXT NOT NULL, value TEXT NOT NULL, reason TEXT NOT NULL,
        created INTEGER NOT NULL, PRIMARY KEY(item,digest));
        CREATE TABLE IF NOT EXISTS circle_preferences (id TEXT PRIMARY KEY, body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS circle_forwards (id TEXT PRIMARY KEY, body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS circle_grants (id TEXT PRIMARY KEY, body TEXT NOT NULL);")?;
    Ok(())
}

// Only these columns may leave the device. Agent token verifiers, UI sessions,
// system keychain references, and paths are deliberately outside the allowlist.
fn snapshot(w: &Workspace) -> Result<Rows> {
    let mut rows = Rows::new();
    let store = &w.catalog.store;
    for mut host in store.list_hosts()? {
        host.keychain = false;
        let key = store.host_key_id(&host.id)?;
        let sealed = if host.protected {
            Some(STANDARD.encode(store.sealed(&host.id)?))
        } else {
            None
        };
        rows.insert(
            format!("host/{}", host.id),
            json!({"profile":host,"sealed":sealed,"key":key}),
        );
    }
    for key in store.ssh_keys()?.as_array().context("SERVICE_ERROR")? {
        let id = as_id(&key["id"])?;
        let mut key = key.clone();
        key.as_object_mut().unwrap().remove("host_count");
        key["sealed"] = json!(STANDARD.encode(store.ssh_key_secret(id)?));
        rows.insert(format!("key/{id}"), key);
    }
    for row in w.snippets.list()?.as_array().context("SERVICE_ERROR")? {
        rows.insert(format!("snippet/{}", as_id(&row["id"])?), row.clone());
    }
    let db = &w.circle.db;
    for (kind, sql) in [
        (
            "note",
            "SELECT id,json_object('host',host_id,'body',body,'author',author,'confirmed',confirmed,'created',created,'layer',layer,'scope',scope) FROM notes",
        ),
        ("agent", "SELECT id,body FROM circle_grants"),
        (
            "agent",
            "SELECT id,json_object('label',label,'mode',mode,'allowed',allowed,'expires',expires,'revoked',revoked) FROM agents WHERE mode!='browser' AND id NOT LIKE 'ext-%'",
        ),
        ("preference", "SELECT id,body FROM circle_preferences"),
        ("forward", "SELECT id,body FROM circle_forwards"),
        (
            "forward",
            "SELECT id,json_object('kind','local','host',host_id,'to',target_host,'port',target_port,'listen',listen_port) FROM forwards",
        ),
        (
            "forward",
            "SELECT id,json_object('kind','reverse','host',host_id,'port',remote_port,'listen',local_port) FROM reverse_forwards",
        ),
        (
            "forward",
            "SELECT id,json_object('kind','dynamic','host',host_id,'listen',listen_port) FROM dynamic_forwards",
        ),
    ] {
        let mut q = db.prepare(sql)?;
        let values = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for value in values {
            let (id, raw) = value?;
            let mut row: Value = serde_json::from_str(&raw)?;
            if kind == "forward" && row.get("device").is_none() {
                row["device"] = json!(w.device.id);
            }
            rows.insert(format!("{kind}/{id}"), row);
        }
    }
    Ok(rows)
}

fn records(db: &Connection) -> Result<BTreeMap<String, Record>> {
    let mut result = BTreeMap::new();
    let mut q = db.prepare("SELECT item,version,value FROM circle_versions")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let version = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        let value = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
        result.insert(row.get(0)?, Record { version, value });
    }
    Ok(result)
}

fn save(db: &Connection, item: &str, record: &Record, imported: bool) -> Result<()> {
    db.execute(
        "INSERT INTO circle_versions VALUES(?1,?2,?3,?4)
        ON CONFLICT(item) DO UPDATE SET version=excluded.version,value=excluded.value",
        params![
            item,
            serde_json::to_string(&record.version)?,
            record.value.to_string(),
            imported
        ],
    )?;
    Ok(())
}

fn archive(db: &Connection, item: &str, value: &Value, reason: &str) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    let contents = value.to_string();
    let digest = format!("{:x}", Sha256::digest(contents.as_bytes()));
    db.execute(
        "INSERT OR IGNORE INTO circle_bin VALUES(?1,?2,?3,?4,?5)",
        params![item, digest, contents, reason, unix()],
    )?;
    Ok(())
}

fn capture(w: &Workspace) -> Result<BTreeMap<String, Record>> {
    let rows = snapshot(w)?;
    let mut known = records(&w.circle.db)?;
    let tx = w.circle.db.unchecked_transaction()?;
    for item in rows
        .keys()
        .chain(known.keys())
        .cloned()
        .collect::<BTreeSet<_>>()
    {
        let value = rows.get(&item).cloned().unwrap_or_default();
        let record = known.entry(item.clone()).or_insert(Record {
            version: Clock::new(),
            value: Value::Null,
        });
        if value == record.value {
            continue;
        }
        if value.is_null() {
            archive(&tx, &item, &record.value, "deleted")?;
        }
        *record.version.entry(w.device.id.clone()).or_default() += 1;
        record.value = value;
        save(&tx, &item, record, false)?;
    }
    tx.execute(
        "DELETE FROM circle_bin WHERE reason='deleted' AND created<?1",
        [unix().saturating_sub(30 * 86400)],
    )?;
    tx.commit()?;
    Ok(known)
}

fn key_bytes(value: &Value) -> Result<Vec<u8>> {
    let bytes = STANDARD.decode(text_field(value, "sealed", 1024 * 1024)?)?;
    ensure!(!bytes.is_empty(), "INVALID_ARGUMENT");
    Ok(bytes)
}

fn apply(db: &Connection, item: &str, value: &Value) -> Result<()> {
    let (kind, id) = item.split_once('/').ok_or_else(invalid)?;
    as_id(&json!(id))?;
    let table = match kind {
        "host" => "hosts",
        "key" => "ssh_keys",
        "snippet" => "snippets",
        "note" => "notes",
        "forward" => "circle_forwards",
        "agent" => "circle_grants",
        "preference" => "circle_preferences",
        _ => bail!("INVALID_ARGUMENT"),
    };
    if value.is_null() {
        db.execute(&format!("DELETE FROM {table} WHERE id=?1"), [id])?;
        if kind == "host" {
            db.execute(
                "INSERT OR REPLACE INTO forgotten VALUES(?1,?2)",
                params![id, unix()],
            )?;
        }
        return Ok(());
    }
    match kind {
        "host" => {
            let mut host: Host = serde_json::from_value(value["profile"].clone())?;
            ensure!(
                host.id == id && !host.keychain && host.jump.len() <= 16,
                "INVALID_ARGUMENT"
            );
            catalog::validate_endpoint_host(&host.host)?;
            ensure!(
                host.port > 0
                    && (host.fingerprint.is_empty()
                        || (host.fingerprint.len() == 50
                            && host.fingerprint.starts_with("SHA256:"))),
                "INVALID_ARGUMENT"
            );
            let existing: Option<String> = db
                .query_row("SELECT profile FROM hosts WHERE id=?1", [id], |r| r.get(0))
                .optional()?;
            if let Some(raw) = existing {
                let old: Host = serde_json::from_str(&raw)?;
                ensure!(
                    old.fingerprint.is_empty() || old.fingerprint == host.fingerprint,
                    "FINGERPRINT_CHANGED"
                );
                host.keychain = old.keychain;
                ensure!(
                    !host.keychain || (!host.protected && value["key"].is_null()),
                    "PEER_CONFLICT"
                );
            }
            let sealed = if host.protected {
                Some(key_bytes(value)?)
            } else {
                None
            };
            db.execute("DELETE FROM forgotten WHERE id=?1", [id])?;
            db.execute("INSERT INTO hosts VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET profile=excluded.profile,sealed=excluded.sealed",
                params![id,serde_json::to_string(&host)?,sealed])?;
            db.execute("DELETE FROM host_ssh_keys WHERE host_id=?1", [id])?;
            if let Some(key) = value["key"].as_str() {
                ensure!(!host.protected, "INVALID_ARGUMENT");
                db.execute("INSERT INTO host_ssh_keys VALUES(?1,?2)", params![id, key])?;
            }
        }
        "key" => {
            ensure!(value["id"] == id, "INVALID_ARGUMENT");
            db.execute("INSERT INTO ssh_keys VALUES(?1,?2,?3,?4,?5,?6)
                ON CONFLICT(id) DO UPDATE SET name=excluded.name WHERE fingerprint=excluded.fingerprint",
                params![id,text_field(value,"name",128)?,text_field(value,"algorithm",128)?,
                    text_field(value,"fingerprint",128)?,text_field(value,"public_key",65536)?,key_bytes(value)?])?;
        }
        "note" => {
            db.execute("INSERT INTO notes(id,host_id,body,author,confirmed,created,layer,scope) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(id) DO UPDATE SET confirmed=excluded.confirmed,body=excluded.body",
                params![id,value["host"].as_str(),text_field(value,"body",65536)?,text_field(value,"author",256)?,
                    value["confirmed"].as_i64(),value["created"].as_u64(),value["layer"].as_str(),value["scope"].as_str()])?;
        }
        "snippet" => {
            ensure!(value["id"] == id, "INVALID_ARGUMENT");
            db.execute("INSERT INTO snippets VALUES(?1,?2,?3,?4)
                ON CONFLICT(id) DO UPDATE SET name=excluded.name,body=excluded.body,updated=excluded.updated",
                params![id,text_field(value,"name",96)?,text_field(value,"body",65536)?,value["updated_at"].as_u64()])?;
        }
        _ => {
            if kind == "agent" && value["revoked"] == 1 {
                db.execute(
                    "UPDATE agents SET revoked=1 WHERE id=?1 AND mode!='browser'",
                    [id],
                )?;
            }
            db.execute(
                &format!("INSERT OR REPLACE INTO {table} VALUES(?1,?2)"),
                params![id, value.to_string()],
            )?;
        }
    }
    Ok(())
}

pub(super) fn sync_out(w: &mut Workspace, peers: &[String]) -> Result<()> {
    let known = capture(w)?;
    let versions: BTreeMap<_, _> = known.iter().map(|(key, rec)| (key, &rec.version)).collect();
    for peer in peers {
        network::sync_send(&w.circle, peer, json!({"versions":versions}))?;
    }
    Ok(())
}

fn send_changes(w: &mut Workspace, peer: &str, versions: BTreeMap<String, Clock>) -> Result<()> {
    let known = capture(w)?;
    let mut updates = BTreeMap::new();
    let mut credentials = BTreeMap::new();
    for (item, record) in known {
        if !versions
            .get(&item)
            .is_some_and(|clock| dominates(clock, &record.version))
        {
            updates.insert(item.clone(), record.clone());
        }
        if let Some(id) = item.strip_prefix("host/")
            && !record.value.is_null()
            && let Some(cred @ (Credentials::Key { .. } | Credentials::Password { .. })) =
                w.catalog.keys.get(id)
        {
            let digest = credential_digest(cred)?;
            if w.circle.sent.get(&(peer.to_string(), id.to_string())) != Some(&digest) {
                credentials.insert(
                    id.to_string(),
                    json!({"auth":cred,"version":record.version,"digest":digest}),
                );
            }
        }
    }
    network::sync_send(
        &w.circle,
        peer,
        json!({"updates":updates,"credentials":credentials}),
    )
}

fn credential_digest(cred: &Credentials) -> Result<String> {
    let bytes = Zeroizing::new(serde_json::to_vec(cred)?);
    Ok(format!("{:x}", Sha256::digest(&*bytes)))
}

pub(super) fn sync_in(w: &mut Workspace, peer: &str, body: Value) -> Result<()> {
    if let Some(versions) = body.get("versions") {
        return send_changes(w, peer, serde_json::from_value(versions.clone())?);
    }
    if let Some(acks) = body["acks"].as_object() {
        for (id, digest) in acks {
            if let Some(digest) = digest.as_str() {
                w.circle
                    .sent
                    .insert((peer.into(), id.clone()), digest.to_owned());
            }
        }
        return Ok(());
    }
    let updates: BTreeMap<String, Record> = serde_json::from_value(body["updates"].clone())?;
    let mut known = capture(w)?;
    let mut changed_hosts = vec![];
    let tx = w.circle.db.unchecked_transaction()?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
    for (item, mut record) in updates {
        ensure!(
            !record.version.is_empty()
                && record
                    .version
                    .values()
                    .all(|v| *v > 0 && *v < i64::MAX as u64),
            "INVALID_ARGUMENT"
        );
        if let Some(old) = known.get(&item) {
            if dominates(&old.version, &record.version) {
                continue;
            }
            if !dominates(&record.version, &old.version) {
                if old.value != record.value {
                    archive(&tx, &item, &record.value, "conflict")?;
                    archive(&tx, &item, &old.value, "conflict")?;
                    if old.value.is_null()
                        || (!record.value.is_null()
                            && old.value.to_string() < record.value.to_string())
                    {
                        record.value = old.value.clone();
                    }
                }
                for (device, count) in &old.version {
                    let n = record.version.entry(device.clone()).or_default();
                    *n = (*n).max(*count);
                }
            }
        }
        if record.value.is_null()
            && let Some(old) = known.get(&item)
        {
            archive(&tx, &item, &old.value, "deleted")?;
        }
        if let Some(id) = item.strip_prefix("host/") {
            changed_hosts.push(id.to_owned());
        }
        apply(&tx, &item, &record.value)?;
        save(&tx, &item, &record, true)?;
        known.insert(item, record);
    }
    tx.commit()?;
    for id in &changed_hosts {
        w.catalog.keys.remove(id);
        w.circle.sent.retain(|(_, host), _| host != id);
    }
    if !changed_hosts.is_empty() {
        w.sftp_pool.invalidate();
    }
    let mut acks = BTreeMap::new();
    if let Some(credentials) = body["credentials"].as_object() {
        for (id, entry) in credentials {
            let Some(host) = known.get(&format!("host/{id}")) else {
                continue;
            };
            if host.value.is_null() || entry["version"] != json!(host.version) {
                continue;
            }
            let auth = catalog::credential(entry)?;
            ensure!(
                matches!(auth, Credentials::Key { .. } | Credentials::Password { .. }),
                "FORBIDDEN"
            );
            let digest = credential_digest(&auth)?;
            ensure!(entry["digest"] == digest, "INVALID_ARGUMENT");
            if !w.catalog.keys.contains_key(id) && !w.circle.locked.contains(id) {
                w.catalog.keys.insert(id.clone(), auth);
                w.sftp_pool.invalidate();
            }
            acks.insert(id, digest);
        }
    }
    if !acks.is_empty() {
        network::sync_send(&w.circle, peer, json!({"acks":acks}))?;
    }
    w.circle.status.entry(peer.to_owned()).or_default().synced = Some(unix());
    Ok(())
}

pub(super) fn clear_synced(w: &mut Workspace) -> Result<()> {
    let tx = w.circle.db.unchecked_transaction()?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
    let mut q = tx.prepare("SELECT item FROM circle_versions WHERE imported=1")?;
    let items = q
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(q);
    for item in items {
        apply(&tx, &item, &Value::Null)?;
    }
    tx.execute_batch("DELETE FROM circle_versions; DELETE FROM circle_bin")?;
    tx.commit()?;
    w.catalog.keys.clear();
    w.sftp_pool.invalidate();
    Ok(())
}
