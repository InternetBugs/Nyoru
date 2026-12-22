//! Replicate typed application records, never SQLite pages or local authentication
//! handles. Per-record version vectors distinguish concurrent edits from retries.
use super::*;
use crate::{
    Credentials, Host, catalog,
    engine::Workspace,
    store::logins::{Login, SAVED, TEMPORARY},
};
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

type Clock = BTreeMap<String, u64>;
type Rows = BTreeMap<String, Value>;

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    version: Clock,
    value: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    conflicts: Vec<Value>,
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
        CREATE TABLE IF NOT EXISTS circle_grants (id TEXT PRIMARY KEY, body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS circle_auth (id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE, portable INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS circle_vault (id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE, body BLOB NOT NULL);")?;
    Ok(())
}

// Only these columns may leave the device. Agent token verifiers, UI sessions,
// system keychain references, and paths are deliberately outside the allowlist.
fn snapshot(w: &Workspace) -> Result<Rows> {
    let mut rows = Rows::new();
    let store = &w.catalog.store;
    let mut query = w.circle.db.prepare(
        "SELECT id,revision FROM saved_logins JOIN circle_auth USING(id) WHERE portable=1",
    )?;
    let revisions = query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<HashMap<String, String>>>()?;
    for mut host in store.list_hosts()? {
        host.keychain = false;
        let key = store.host_key_id(&host.id)?;
        if host.protected {
            host.protected = w.circle.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM circle_auth WHERE id=?1 AND portable=1)",
                [&host.id],
                |r| r.get(0),
            )?;
        }
        let sealed = if host.protected {
            Some(STANDARD.encode(store.sealed(&host.id)?))
        } else {
            None
        };
        let revision = revisions
            .get(&host.id)
            .or_else(|| w.circle.credential_versions.get(&host.id));
        rows.insert(
            format!("host/{}", host.id),
            json!({"profile":host,"sealed":sealed,"key":key,"credential":revision}),
        );
    }
    for key in store.ssh_keys()?.as_array().context("SERVICE_ERROR")? {
        let id = as_id(&key["id"])?;
        let mut key = key.clone();
        key.as_object_mut().unwrap().remove("host_count");
        key.as_object_mut().unwrap().remove("legacy");
        let (sealed, revision) = store.ssh_key_envelope(id)?;
        key["sealed"] = json!(STANDARD.encode(sealed));
        if let Some(revision) = revision {
            key["revision"] = json!(revision);
        }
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
            "SELECT id,json_object('id',id,'label',label,'mode',mode,'host_ids',json(allowed),'expires',expires,'revoked',revoked) FROM agents WHERE mode!='browser' AND id NOT LIKE 'ext-%'",
        ),
        ("preference", "SELECT id,body FROM circle_preferences"),
        (
            "reminder",
            "SELECT id,json_object('host',host_id,'title',title,'note',note,'due',due,'created',created) FROM reminders",
        ),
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
            let id = if kind == "agent" && row.get("device").is_none() {
                row["device"] = json!(w.device.id);
                format!("{:x}", Sha256::digest(format!("{}/{}", w.device.id, id)))
            } else {
                id
            };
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
        result.insert(
            row.get(0)?,
            Record {
                version,
                value,
                conflicts: vec![],
            },
        );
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

pub(super) fn prune_key_wrappings(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM ssh_key_wrappings WHERE revision NOT IN (
            SELECT revision FROM ssh_keys WHERE revision IS NOT NULL
            UNION SELECT json_extract(value,'$.revision') FROM circle_bin
            WHERE item LIKE 'key/%' AND json_extract(value,'$.revision') IS NOT NULL
        )",
        [],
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
            conflicts: vec![],
        });
        let mut value = value;
        if item.starts_with("host/") && !value.is_null() && value["credential"].is_null() {
            value["credential"] = record.value["credential"].clone();
        }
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
    prune_key_wrappings(&tx)?;
    tx.commit()?;
    Ok(known)
}

fn key_bytes(value: &Value) -> Result<Vec<u8>> {
    let bytes = STANDARD.decode(text_field(value, "sealed", 1024 * 1024)?)?;
    ensure!(nyoru_vault::is_sealed(&bytes), "INVALID_ARGUMENT");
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
        "reminder" => "reminders",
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
            let private_source: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM circle_auth WHERE id=?1 AND portable=0)",
                [id],
                |r| r.get(0),
            )?;
            if private_source {
                host.protected = db.query_row(
                    "SELECT json_extract(profile,'$.protected') FROM hosts WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                db.execute(
                    "UPDATE hosts SET profile=?2 WHERE id=?1",
                    params![id, serde_json::to_string(&host)?],
                )?;
                return Ok(());
            }
            let sealed = if host.protected {
                Some(key_bytes(value)?)
            } else {
                None
            };
            db.execute("DELETE FROM forgotten WHERE id=?1", [id])?;
            db.execute("INSERT INTO hosts VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET profile=excluded.profile,sealed=excluded.sealed",
                params![id,serde_json::to_string(&host)?,sealed])?;
            db.execute("INSERT OR REPLACE INTO circle_auth VALUES(?1,1)", [id])?;
            db.execute("DELETE FROM host_ssh_keys WHERE host_id=?1", [id])?;
            if let Some(key) = value["key"].as_str() {
                ensure!(!host.protected, "INVALID_ARGUMENT");
                db.execute("INSERT INTO host_ssh_keys VALUES(?1,?2)", params![id, key])?;
            }
        }
        "key" => {
            ensure!(value["id"] == id, "INVALID_ARGUMENT");
            let revision = value["revision"].as_str();
            let sealed = if let Some(revision) = revision {
                let wrapped: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM ssh_key_wrappings WHERE revision=?1)",
                    [revision],
                    |r| r.get(0),
                )?;
                ensure!(wrapped, "CREDENTIAL_REQUIRED");
                STANDARD.decode(text_field(value, "sealed", 1024 * 1024)?)?
            } else {
                key_bytes(value)?
            };
            db.execute("INSERT INTO ssh_keys(id,name,algorithm,fingerprint,public_key,sealed,revision) VALUES(?1,?2,?3,?4,?5,?6,?7)
                ON CONFLICT(id) DO UPDATE SET name=excluded.name,sealed=excluded.sealed,revision=excluded.revision WHERE fingerprint=excluded.fingerprint",
                params![id,text_field(value,"name",128)?,text_field(value,"algorithm",128)?,
                    text_field(value,"fingerprint",128)?,text_field(value,"public_key",65536)?,sealed,revision])?;
        }
        "reminder" => {
            db.execute("INSERT INTO reminders(id,host_id,title,note,due,created) VALUES(?1,?2,?3,?4,?5,?6)
                ON CONFLICT(id) DO UPDATE SET title=excluded.title,note=excluded.note,due=excluded.due",
                params![id,as_id(&value["host"])?,text_field(value,"title",1024)?,value["note"].as_str(),value["due"].as_u64(),value["created"].as_u64()])?;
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
                params![id,text_field(value,"name",96)?,value["body"].as_str().filter(|s|s.len()<=65536).ok_or_else(invalid)?,value["updated_at"].as_u64()])?;
        }
        _ => {
            if kind == "agent" {
                let source = as_id(&value["device"])?;
                let agent = as_id(&value["id"])?;
                ensure!(
                    format!("{:x}", Sha256::digest(format!("{source}/{agent}"))) == id
                        && matches!(
                            value["mode"].as_str(),
                            Some("operate" | "approve" | "observe")
                        )
                        && value["host_ids"].is_array(),
                    "INVALID_ARGUMENT"
                );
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
        network::sync_send(
            &w.circle,
            peer,
            json!({"versions":versions,"saved_logins":true,"managed_keys":true}),
        )?;
    }
    Ok(())
}

fn send_changes(
    w: &mut Workspace,
    peer: &str,
    versions: BTreeMap<String, Clock>,
    saved_logins: bool,
    managed_keys: bool,
) -> Result<()> {
    let known = capture(w)?;
    let managed: BTreeSet<_> = known
        .iter()
        .filter_map(|(item, record)| {
            item.strip_prefix("key/")
                .filter(|_| record.value["revision"].is_string())
                .map(str::to_owned)
        })
        .collect();
    let mut updates = BTreeMap::new();
    let mut credentials = BTreeMap::new();
    let mut key_secrets = BTreeMap::new();
    let mut size = 0;
    // Keep each frame well below the transport ceiling. Send referenced keys
    // before hosts, dependent rows after hosts and deleted keys last.
    let mut ordered: Vec<_> = known.into_iter().collect();
    ordered.sort_by_key(|(item, record)| match item.split_once('/') {
        Some(("key", _)) if record.value.is_null() => 3,
        Some(("key", _)) => 0,
        Some(("host", _)) => 1,
        _ => 2,
    });
    for (item, record) in ordered {
        let linked = record.value["key"]
            .as_str()
            .is_some_and(|id| managed.contains(id));
        if !managed_keys
            && (linked
                || item
                    .strip_prefix("key/")
                    .is_some_and(|id| managed.contains(id)))
        {
            continue;
        }
        if size >= 4 * 1024 * 1024 {
            network::sync_send(
                &w.circle,
                peer,
                json!({"updates":updates,"credentials":credentials,"key_secrets":key_secrets}),
            )?;
            updates.clear();
            credentials.clear();
            key_secrets.clear();
            size = 0;
        }
        if !versions
            .get(&item)
            .is_some_and(|clock| dominates(clock, &record.version))
        {
            let mut outgoing = record.clone();
            let mut query = w
                .circle
                .db
                .prepare("SELECT value FROM circle_bin WHERE item=?1 AND reason='conflict'")?;
            for raw in query.query_map([&item], |r| r.get::<_, String>(0))? {
                outgoing.conflicts.push(serde_json::from_str(&raw?)?);
            }
            // Only the authenticated transport sees the data keys. Records and conflict
            // history contain ciphertext and a revision, identical on every device.
            if let Some(id) = item.strip_prefix("key/") {
                if !managed_keys {
                    outgoing.conflicts.retain(|v| v["revision"].is_null());
                }
                for value in std::iter::once(&outgoing.value).chain(&outgoing.conflicts) {
                    if let Some(revision) = value["revision"].as_str() {
                        let secret = w.catalog.store.ssh_key_secret(id, revision)?;
                        key_secrets.insert(revision.to_owned(), STANDARD.encode(&*secret));
                    }
                }
            }
            size += item.len() + serde_json::to_vec(&outgoing)?.len() + 8;
            updates.insert(item.clone(), outgoing);
        }
        if let Some(id) = item.strip_prefix("host/")
            && !linked
            && !record.value.is_null()
            && let Some(cred @ (Credentials::Key { .. } | Credentials::Password { .. })) =
                w.catalog.keys.get(id)
        {
            let revision = record.value["credential"].as_str().unwrap_or_default();
            if revision.starts_with(TEMPORARY) {
                continue;
            }
            let digest = credential_digest(cred, &record.version)?;
            if w.circle.sent.get(&(peer.to_string(), id.to_string())) != Some(&digest) {
                let mut entry = json!({"version":record.version,"digest":digest});
                if saved_logins && revision.starts_with(SAVED) {
                    let Some(login) = w.catalog.store.saved_login(id)? else {
                        continue;
                    };
                    entry["login"] = login.packet();
                } else {
                    entry["auth"] = serde_json::to_value(cred)?;
                }
                size += id.len() + Zeroizing::new(serde_json::to_vec(&entry)?).len() + 8;
                credentials.insert(id.to_string(), entry);
            }
        }
    }
    network::sync_send(
        &w.circle,
        peer,
        json!({"updates":updates,"credentials":credentials,"key_secrets":key_secrets}),
    )
}

fn credential_digest(cred: &Credentials, version: &Clock) -> Result<String> {
    let bytes = Zeroizing::new(serde_json::to_vec(&(version, cred))?);
    Ok(format!("{:x}", Sha256::digest(&*bytes)))
}

pub(super) fn sync_in(w: &mut Workspace, peer: &str, body: Value) -> Result<()> {
    if let Some(versions) = body.get("versions") {
        return send_changes(
            w,
            peer,
            serde_json::from_value(versions.clone())?,
            body["saved_logins"] == true,
            body["managed_keys"] == true,
        );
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
    let mut changed_hosts = BTreeSet::new();
    let mut reset_keys = BTreeSet::new();
    let mut incoming_versions = BTreeMap::new();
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
        if let Some(id) = item.strip_prefix("host/") {
            incoming_versions.insert(
                id.to_owned(),
                (record.version.clone(), record.value["credential"].clone()),
            );
        }
        let prior = known.get(&item);
        if prior.is_some_and(|old| dominates(&old.version, &record.version)) {
            continue;
        }
        if let Some(id) = item.strip_prefix("key/") {
            for value in std::iter::once(&record.value).chain(&record.conflicts) {
                w.catalog
                    .store
                    .receive_ssh_key(&tx, id, value, &body["key_secrets"])?;
            }
        }
        if prior.is_some_and(|old| dominates(&record.version, &old.version)) {
            tx.execute(
                "DELETE FROM circle_bin WHERE item=?1 AND reason='conflict'",
                [&item],
            )?;
        }
        for version in record.conflicts.drain(..) {
            archive(&tx, &item, &version, "conflict")?;
        }
        if let Some(old) = prior {
            if !dominates(&record.version, &old.version) {
                if old.value != record.value {
                    // A matching login may have independently generated version tokens.
                    // Compare credentials in memory only and never persist the comparison.
                    let identical_login = item.strip_prefix("host/").is_some_and(|id| {
                        old.value["profile"] == record.value["profile"]
                            && old.value["key"] == record.value["key"]
                            && old.value["sealed"].is_null()
                            && record.value["sealed"].is_null()
                            && w.catalog.keys.get(id).is_some_and(|cred| {
                                credential_digest(cred, &record.version)
                                    .is_ok_and(|digest| body["credentials"][id]["digest"] == digest)
                            })
                    });
                    if !identical_login && !item.starts_with("preference/recent.") {
                        archive(&tx, &item, &record.value, "conflict")?;
                        archive(&tx, &item, &old.value, "conflict")?;
                    }
                    let keep_old = if item.starts_with("preference/recent.") {
                        old.value.as_u64() > record.value.as_u64()
                    } else {
                        old.value.is_null()
                            || (!record.value.is_null()
                                && old.value.to_string() < record.value.to_string())
                    };
                    if keep_old {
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
            if let Some(old) = prior.filter(|v| !v.value.is_null() && !record.value.is_null()) {
                let fp = &old.value["profile"]["fingerprint"];
                if fp.as_str().is_some_and(|v| !v.is_empty())
                    && &record.value["profile"]["fingerprint"] != fp
                {
                    archive(&tx, &item, &record.value, "fingerprint")?;
                    continue;
                }
            }
            if known.get(&item).is_none_or(|old| {
                record.value.is_null()
                    || old.value["credential"] != record.value["credential"]
                    || old.value["profile"]["fingerprint"] != record.value["profile"]["fingerprint"]
                    || old.value["profile"]["username"] != record.value["profile"]["username"]
                    || old.value["profile"]["host"] != record.value["profile"]["host"]
                    || old.value["profile"]["port"] != record.value["profile"]["port"]
                    || old.value["key"] != record.value["key"]
            }) {
                reset_keys.insert(id.to_owned());
                tx.execute("DELETE FROM circle_vault WHERE id=?1", [id])?;
                // Pinning the first fingerprint may arrive without a fresh credential packet.
                tx.execute(
                    "DELETE FROM saved_logins WHERE id=?1 AND revision IS NOT ?2 AND NOT EXISTS
                        (SELECT 1 FROM circle_auth WHERE id=?1 AND portable=0)",
                    params![id, record.value["credential"].as_str()],
                )?;
            }
            changed_hosts.insert(id.to_owned());
        }
        // A migration or a replacement certificate can arrive without a host update.
        if let Some(key) = item.strip_prefix("key/")
            && prior.is_some_and(|old| old.value["sealed"] != record.value["sealed"])
        {
            let mut query = tx.prepare("SELECT host_id FROM host_ssh_keys WHERE key_id=?1")?;
            for row in query.query_map([key], |r| r.get::<_, String>(0))? {
                let id = row?;
                tx.execute("DELETE FROM circle_vault WHERE id=?1", [&id])?;
                reset_keys.insert(id.clone());
                changed_hosts.insert(id);
            }
        }
        if let Some(id) = item
            .strip_prefix("snippet/")
            .filter(|_| !record.value.is_null())
        {
            let name = text_field(&record.value, "name", 96)?.to_owned();
            let other: Option<String> = tx
                .query_row(
                    "SELECT id FROM snippets WHERE name=?1 AND id<>?2",
                    params![name, id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(other) = other {
                let suffix = id.max(&other);
                let alt = format!(
                    "{} ({})",
                    name.chars().take(24).collect::<String>(),
                    &suffix[..suffix.len().min(8)]
                );
                if suffix == id {
                    record.value["name"] = json!(alt);
                    *record.version.entry(w.device.id.clone()).or_default() += 1;
                } else {
                    tx.execute(
                        "UPDATE snippets SET name=?1 WHERE id=?2",
                        params![alt, other],
                    )?;
                }
            }
        }
        apply(&tx, &item, &record.value)?;
        save(&tx, &item, &record, true)?;
        known.insert(item, record);
    }
    tx.commit()?;
    for id in &reset_keys {
        w.catalog.keys.remove(id);
        w.circle.credential_versions.remove(id);
        w.circle.sent.retain(|(_, host), _| host != id);
    }
    for id in &changed_hosts {
        if known[&format!("host/{id}")].value.is_null() {
            w.detach_host(id);
        } else if !w.circle.locked.contains(id)
            && let Some(key) = w.catalog.store.host_key_id(id)?
            && let Ok(Some(auth)) = w.catalog.store.open_ssh_key(&key)
        {
            w.catalog.keys.insert(id.clone(), auth);
        }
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
            let version = if entry["version"] == json!(host.version) {
                &host.version
            } else if let Some((clock, credential)) = incoming_versions.get(id)
                && entry["version"] == json!(clock)
                && *credential == host.value["credential"]
                && !credential.is_null()
            {
                clock
            } else {
                continue;
            };
            let revision = host.value["credential"].as_str().unwrap_or_default();
            if host.value.is_null() || revision.starts_with(TEMPORARY) {
                continue;
            }
            let login = if revision.starts_with(SAVED) {
                // Older members only relay live credentials. Wait for the matching saved copy.
                let Some(packet) = entry.get("login") else {
                    continue;
                };
                ensure!(
                    host.value["profile"]["protected"] == false && host.value["key"].is_null(),
                    "INVALID_ARGUMENT"
                );
                Some(Login::receive(packet, revision)?)
            } else {
                None
            };
            let auth = match &login {
                Some(login) => login.open(id)?,
                None => catalog::credential(entry)?,
            };
            ensure!(
                matches!(auth, Credentials::Key { .. } | Credentials::Password { .. }),
                "FORBIDDEN"
            );
            let digest = credential_digest(&auth, version)?;
            ensure!(entry["digest"] == digest, "INVALID_ARGUMENT");
            let private_source: bool = w.circle.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM circle_auth WHERE id=?1 AND portable=0)",
                [id],
                |r| r.get(0),
            )?;
            acks.insert(id, digest);
            if private_source {
                continue;
            }
            if let Some(login) = &login {
                if w.catalog.store.host(id)?.keychain {
                    continue;
                }
                w.catalog.store.write_login(id, login)?;
            }
            if w.catalog.keys.contains_key(id) || w.circle.locked.contains(id) {
                continue;
            }
            if login.is_none() && w.circle.settings.auto_unlock {
                super::vault::store(&w.circle, id, &auth)?;
            }
            w.catalog.keys.insert(id.clone(), auth);
            w.sftp_pool.invalidate();
        }
    }
    if !acks.is_empty() {
        network::sync_send(&w.circle, peer, json!({"acks":acks}))?;
    }
    w.circle.status.entry(peer.to_owned()).or_default().synced = Some(unix());
    w.circle.status.entry(peer.to_owned()).or_default().error = None;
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
    let mut unlinked = vec![];
    for item in &items {
        if let Some(key) = item.strip_prefix("key/") {
            let mut query =
                tx.prepare("DELETE FROM host_ssh_keys WHERE key_id=?1 RETURNING host_id")?;
            for row in query.query_map([key], |r| r.get::<_, String>(0))? {
                let id = row?;
                tx.execute("DELETE FROM circle_vault WHERE id=?1", [&id])?;
                unlinked.push(id);
            }
        }
        apply(&tx, item, &Value::Null)?;
    }
    tx.execute_batch("DELETE FROM circle_versions; DELETE FROM circle_bin")?;
    prune_key_wrappings(&tx)?;
    tx.commit()?;
    for id in unlinked {
        w.catalog.keys.remove(&id);
    }
    for id in items.iter().filter_map(|item| item.strip_prefix("host/")) {
        w.detach_host(id);
        w.circle.credential_versions.remove(id);
    }
    w.sftp_pool.invalidate();
    Ok(())
}

pub(super) fn rules(circle: &Circle) -> Result<Value> {
    let mut result = json!({"agents":[],"forwards":[]});
    for (key, sql) in [
        ("agents", "SELECT body FROM circle_grants"),
        ("forwards", "SELECT body FROM circle_forwards"),
    ] {
        let mut query = circle.db.prepare(sql)?;
        for row in query.query_map([], |r| r.get::<_, String>(0))? {
            let mut rule: Value = serde_json::from_str(&row?)?;
            let Some(device) = rule["device"]
                .as_str()
                .and_then(|id| circle.settings.roster.members.get(id))
            else {
                continue;
            };
            if device.id != circle.device.id {
                rule["name"] = json!(device.name);
                result[key].as_array_mut().unwrap().push(rule);
            }
        }
    }
    Ok(result)
}

pub(super) fn bin(w: &Workspace) -> Result<Value> {
    capture(w)?;
    let db = &w.circle.db;
    let mut q=db.prepare("SELECT item,digest,reason,created,
        COALESCE(json_extract(value,'$.profile.name'),json_extract(value,'$.name'),json_extract(value,'$.label'),item),
        substr(COALESCE(json_extract(value,'$.profile.fingerprint'), json_extract(value,'$.body'), json_extract(value,'$.fingerprint'), ''),1,180)
        FROM circle_bin WHERE reason!='deleted' OR created>=?1 ORDER BY created DESC LIMIT 200")?;
    let rows=q.query_map([unix().saturating_sub(30*86400)],|r|Ok(json!({
        "item":r.get::<_,String>(0)?,"digest":r.get::<_,String>(1)?,"reason":r.get::<_,String>(2)?,
        "created":r.get::<_,u64>(3)?,"name":r.get::<_,String>(4)?,"preview":r.get::<_,String>(5)?
    })))?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<Vec<_>>>()?))
}

pub(super) fn restore(w: &mut Workspace, req: &Value) -> Result<Value> {
    let item = text_field(req, "item", 128)?;
    let digest = as_id(&req["digest"])?;
    let mut known = capture(w)?;
    let tx = w.circle.db.unchecked_transaction()?;
    let raw: String = tx
        .query_row(
            "SELECT value FROM circle_bin WHERE item=?1 AND digest=?2 AND
        (reason!='deleted' OR created>=?3)",
            params![item, digest, unix().saturating_sub(30 * 86400)],
            |r| r.get(0),
        )
        .optional()?
        .context("NOT_FOUND")?;
    let record = known.get_mut(item).context("NOT_FOUND")?;
    let value = serde_json::from_str(&raw)?;
    apply(&tx, item, &value)?;
    if let Some(id) = item.strip_prefix("host/") {
        tx.execute("DELETE FROM circle_vault WHERE id=?1", [id])?;
        tx.execute("DELETE FROM saved_logins WHERE id=?1", [id])?;
    }
    *record.version.entry(w.device.id.clone()).or_default() += 1;
    record.value = value;
    save(&tx, item, record, false)?;
    tx.execute("DELETE FROM circle_bin WHERE item=?1", [item])?;
    prune_key_wrappings(&tx)?;
    tx.commit()?;
    if let Some(id) = item.strip_prefix("host/") {
        w.circle.credential_versions.remove(id);
        w.catalog.keys.remove(id);
        w.sftp_pool.invalidate();
    }
    Ok(json!({"restored":true}))
}

pub(super) fn preferences(db: &Connection, req: &Value) -> Result<Value> {
    if let Some(v) = req.get("value") {
        let id = as_id(&req["id"])?;
        ensure!(
            id == "appearance"
                || id == "layout"
                || id.starts_with("favorite.")
                || id.starts_with("recent."),
            "INVALID_ARGUMENT"
        );
        ensure!(v.to_string().len() <= 1024, "INVALID_ARGUMENT");
        db.execute(
            "INSERT OR REPLACE INTO circle_preferences VALUES(?1,?2)",
            params![id, v.to_string()],
        )?;
    }
    let mut q = db.prepare("SELECT id,body FROM circle_preferences")?;
    let mut rows = q.query([])?;
    let mut result = json!({});
    while let Some(row) = rows.next()? {
        result[row.get::<_, String>(0)?] = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
    }
    Ok(result)
}
