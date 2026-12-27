//! SQLite contains public profiles, token verifiers, evidence of requests and notes.
//! Live terminal buffers, unsealed keys, and SSH output never enter SQLite.
use crate::{Actor, Credentials, Host, as_id, invalid, text_field, unix};
use anyhow::{Result, bail, ensure};
use nyoru_protocol::{new_secret, ok};
use ring::hmac;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
#[cfg(feature = "mesh-fixture")]
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;

mod access;
mod hosts;
pub(crate) mod logins;
mod public_status;
mod recovery;
mod ssh_keys;

pub struct Store {
    conn: Connection,
    login_key: ring::aead::LessSafeKey,
    journal_key: hmac::Key,
    owner: String,
    #[cfg(feature = "mesh-fixture")]
    peer_progress: Arc<PeerProgress>,
}

/// 一条逐项审批快照。id 是 owner 面的复合编号 "agent/request"。
pub struct Approval {
    pub id: String,
    pub agent: String,
    pub request: String,
    pub op: String,
    pub host_id: Option<String>,
    pub session_id: Option<String>,
    pub fp: String,
    pub snapshot: String,
    pub expires: u64,
    pub status: String,
    pub result: Option<String>,
}

/// Durable metadata for a resumable file transfer. The remote temporary file
/// remains the source of truth for upload bytes. SQLite only records the
/// transfer contract and ranges already confirmed by the Worker.
pub struct TransferRecord {
    pub id: String,
    pub host_id: String,
    pub path: String,
    pub temp_path: Option<String>,
    pub upload: bool,
    pub size: u64,
    pub version: Option<String>,
    pub overwrite: bool,
    pub expected_sha256: Option<String>,
    pub ranges: Vec<(u64, u64)>,
    pub committing: bool,
}

/// Public pairing metadata. The local mesh private keys stay in protected
/// files under NYORU_HOME and never enter this table or a sync update.
#[cfg(feature = "mesh-fixture")]
pub struct PeerRecord {
    pub workspace: String,
    pub host_id: String,
    pub peer_device: String,
    pub credential: bool,
    pub sync_anchor: Vec<u8>,
    pub rpc_anchor: Vec<u8>,
    pub imported_key: bool,
    pub sync_version: u64,
    pub rpc_sent: u64,
    pub rpc_received: u64,
}

/// A second SQLite connection used by mesh callbacks. RPC sequence numbers
/// must be committed before a request is offered or dispatched, while the
/// normal Worker connection may be held by the request handler.
#[cfg(feature = "mesh-fixture")]
pub(crate) struct PeerProgress {
    conn: Mutex<Connection>,
}

#[cfg(feature = "mesh-fixture")]
impl PeerProgress {
    fn open(path: &Path) -> Result<Arc<Self>> {
        let conn = Connection::open(path.join("workspace.sqlite3"))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    pub(crate) fn save_rpc(&self, sent: bool, value: u64) -> Result<()> {
        let column = if sent { "rpc_sent" } else { "rpc_received" };
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("PEER_PROGRESS_LOCKED"))?;
        let changed = conn.execute(
            &format!("UPDATE peer_pairing SET {column}=?1 WHERE id=1 AND {column}<?1"),
            [value],
        )?;
        ensure!(changed == 1, "PEER_UNPAIRED");
        Ok(())
    }
}

fn verifier(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

impl Store {
    pub(crate) fn check_circle_member(&self, id: &str) -> Result<()> {
        let active: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM circle, json_each(state, '$.roster.members') m
                WHERE m.key=?1 AND json_extract(state,'$.mode') != 'offline')",
            [id],
            |row| row.get(0),
        )?;
        ensure!(active, "FORBIDDEN");
        Ok(())
    }
    pub fn open(home: &Path, owner: String, worker: &str) -> Result<Self> {
        let conn = Connection::open(home.join("workspace.sqlite3"))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;
        PRAGMA foreign_keys=ON;
        PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS hosts(id TEXT PRIMARY KEY, profile TEXT NOT NULL, sealed BLOB);
        CREATE TABLE IF NOT EXISTS saved_logins(
            id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE,
            revision TEXT NOT NULL, wrapped BLOB, sealed BLOB,
            CHECK((wrapped IS NULL) = (sealed IS NULL)));
        CREATE TABLE IF NOT EXISTS ssh_keys(id TEXT PRIMARY KEY, name TEXT NOT NULL, algorithm TEXT NOT NULL, fingerprint TEXT NOT NULL UNIQUE, public_key TEXT NOT NULL, sealed BLOB NOT NULL, revision TEXT);
        CREATE TABLE IF NOT EXISTS ssh_key_wrappings(revision TEXT PRIMARY KEY, wrapped BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS host_ssh_keys(host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE, key_id TEXT NOT NULL REFERENCES ssh_keys(id));
        CREATE TABLE IF NOT EXISTS forgotten(id TEXT PRIMARY KEY, deleted_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS agents(id TEXT PRIMARY KEY, label TEXT NOT NULL, mode TEXT NOT NULL, allowed TEXT NOT NULL, verifier TEXT NOT NULL UNIQUE, expires INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS notes(id TEXT PRIMARY KEY, host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE, layer TEXT NOT NULL DEFAULT 'host' CHECK(layer IN ('global','group','host','service')), scope TEXT, body TEXT NOT NULL, author TEXT NOT NULL, confirmed INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS provenance(note_id TEXT PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE, session_id TEXT, reviewer TEXT, reviewed_at INTEGER);
        CREATE TABLE IF NOT EXISTS requests(actor TEXT NOT NULL, id TEXT NOT NULL, digest BLOB NOT NULL, time INTEGER NOT NULL, op TEXT NOT NULL, status TEXT NOT NULL, PRIMARY KEY(actor,id));
        CREATE TABLE IF NOT EXISTS audit(id INTEGER PRIMARY KEY, actor TEXT NOT NULL, op TEXT NOT NULL, target TEXT NOT NULL, time INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS approvals(id TEXT PRIMARY KEY, agent TEXT NOT NULL, request TEXT NOT NULL, op TEXT NOT NULL, host_id TEXT, session_id TEXT, fp TEXT NOT NULL, snapshot TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL, status TEXT NOT NULL, result TEXT);
        CREATE TABLE IF NOT EXISTS forwards(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, target_host TEXT NOT NULL, target_port INTEGER NOT NULL, listen_port INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS reverse_forwards(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, remote_port INTEGER NOT NULL, local_port INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS dynamic_forwards(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, listen_port INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS reminders(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, title TEXT NOT NULL, note TEXT, due INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS extensions(id TEXT PRIMARY KEY, name TEXT NOT NULL, allowed_ops TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS backup_config(id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL DEFAULT 0, dir TEXT NOT NULL DEFAULT '', interval_hours INTEGER NOT NULL DEFAULT 24, keep INTEGER NOT NULL DEFAULT 30, last_run INTEGER, last_result TEXT, last_path TEXT);
        CREATE TABLE IF NOT EXISTS paused_probes(host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS public_status_config(id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL DEFAULT 0, interval_seconds INTEGER NOT NULL DEFAULT 30);
        CREATE TABLE IF NOT EXISTS public_status_hosts(host_id TEXT PRIMARY KEY REFERENCES hosts(id) ON DELETE CASCADE, label TEXT NOT NULL, position INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS transfers(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, path TEXT NOT NULL, temp_path TEXT, upload INTEGER NOT NULL, size INTEGER NOT NULL, version TEXT, overwrite INTEGER NOT NULL, expected_sha256 TEXT, ranges TEXT NOT NULL, created INTEGER NOT NULL, committing INTEGER NOT NULL DEFAULT 0);")?;
        #[cfg(feature = "mesh-fixture")]
        conn.execute_batch("
        CREATE TABLE IF NOT EXISTS recovery_config(id INTEGER PRIMARY KEY CHECK(id=1), workspace TEXT NOT NULL, devices TEXT NOT NULL, required INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS recovery_requests(workspace TEXT NOT NULL, intake TEXT NOT NULL, device TEXT NOT NULL, asker TEXT NOT NULL, created INTEGER NOT NULL, confirmed INTEGER NOT NULL DEFAULT 0, proof TEXT, PRIMARY KEY(workspace,intake));
        CREATE TABLE IF NOT EXISTS recovery_intakes(id TEXT PRIMARY KEY, workspace TEXT NOT NULL, device TEXT NOT NULL, created INTEGER NOT NULL, confirmed TEXT NOT NULL DEFAULT '[]', granted INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS recovery_claims(workspace TEXT NOT NULL, intake TEXT NOT NULL, device TEXT NOT NULL, granted_by TEXT NOT NULL, created INTEGER NOT NULL, PRIMARY KEY(workspace,intake));
        CREATE TABLE IF NOT EXISTS peer_pairing(id INTEGER PRIMARY KEY CHECK(id=1), workspace TEXT NOT NULL, host_id TEXT NOT NULL, peer_device TEXT NOT NULL, credential INTEGER NOT NULL, sync_anchor BLOB NOT NULL, rpc_anchor BLOB NOT NULL, imported_key INTEGER NOT NULL DEFAULT 0, sync_version INTEGER NOT NULL DEFAULT 0, rpc_sent INTEGER NOT NULL DEFAULT 0, rpc_received INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL); ")?;
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('transfers') WHERE name='committing')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            conn.execute(
                "ALTER TABLE transfers ADD COLUMN committing INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        // A NULL revision identifies a legacy passphrase-protected age entry.
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('ssh_keys') WHERE name='revision')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            conn.execute("ALTER TABLE ssh_keys ADD COLUMN revision TEXT", [])?;
        }
        // 旧库迁移：原 notes 的 host_id 非空且无 layer 列。FK 关闭期间重建，
        // 旧行按 host 层原样保留；provenance 的引用按表名继续指向新表。
        let legacy = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes') \
             AND NOT EXISTS(SELECT 1 FROM pragma_table_info('notes') WHERE name='layer')",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if legacy {
            conn.execute_batch("PRAGMA foreign_keys=OFF")?;
            conn.execute_batch(
                "BEGIN;
                CREATE TABLE notes_migrated(id TEXT PRIMARY KEY, host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE, layer TEXT NOT NULL DEFAULT 'host' CHECK(layer IN ('global','group','host','service')), scope TEXT, body TEXT NOT NULL, author TEXT NOT NULL, confirmed INTEGER NOT NULL, created INTEGER NOT NULL);
                INSERT INTO notes_migrated(id,host_id,body,author,confirmed,created,layer,scope) SELECT id,host_id,body,author,confirmed,created,'host',NULL FROM notes;
                DROP TABLE notes;
                ALTER TABLE notes_migrated RENAME TO notes;
                COMMIT;",
            )?;
            conn.execute_batch("PRAGMA foreign_keys=ON")?;
        }
        #[cfg(feature = "mesh-fixture")]
        let peer_progress = PeerProgress::open(home)?;
        Ok(Self {
            conn,
            login_key: logins::device_key(home)?,
            owner,
            journal_key: hmac::Key::new(hmac::HMAC_SHA256, worker.as_bytes()),
            #[cfg(feature = "mesh-fixture")]
            peer_progress,
        })
    }

    #[cfg(feature = "mesh-fixture")]
    pub(crate) fn peer_progress(&self) -> Arc<PeerProgress> {
        self.peer_progress.clone()
    }

    pub fn approve(&self, id: &str, reviewer: &str) -> Result<Value> {
        let tx = self.conn.unchecked_transaction()?;
        ensure!(
            tx.execute(
                "UPDATE notes SET confirmed=1 WHERE id=?1 AND confirmed=0",
                [id]
            )? == 1,
            "NOT_FOUND"
        );
        tx.execute("INSERT INTO provenance(note_id,reviewer,reviewed_at) VALUES(?1,?2,?3) ON CONFLICT(note_id) DO UPDATE SET reviewer=excluded.reviewer,reviewed_at=excluded.reviewed_at",params![id,reviewer,unix()])?;
        tx.commit()?;
        Ok(json!({"id":id,"confirmed":true}))
    }
    pub fn audit(&self, actor: &str, op: &str, target: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audit(actor,op,target,time) VALUES(?1,?2,?3,?4)",
            params![actor, op, target, unix()],
        )?;
        Ok(())
    }
    pub fn events(&self) -> Result<Value> {
        let mut q = self
            .conn
            .prepare("SELECT actor,op,target,time FROM audit ORDER BY id DESC LIMIT 100")?;
        Ok(Value::Array(q.query_map([],|r|Ok(json!({"actor":r.get::<_,String>(0)?,"op":r.get::<_,String>(1)?,"target":r.get::<_,String>(2)?,"time":r.get::<_,u64>(3)?})))?.collect::<rusqlite::Result<Vec<_>>>()?))
    }
    /// A durable reservation precedes every side effect. A crash leaves an unknown outcome.
    pub fn reserve(&self, actor: &str, id: &str, req: &Value) -> Result<Option<String>> {
        let bytes = zeroize::Zeroizing::new(serde_json::to_vec(req)?);
        let signature = hmac::sign(&self.journal_key, &bytes);
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO requests VALUES(?1,?2,?3,?4,?5,'RESULT_UNKNOWN')",
            params![
                actor,
                id,
                signature.as_ref(),
                unix(),
                req["op"].as_str().unwrap_or_default()
            ],
        )?;
        if n > 0 {
            return Ok(None);
        }
        let (digest, status) = self.conn.query_row(
            "SELECT digest,status FROM requests WHERE actor=?1 AND id=?2",
            params![actor, id],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)),
        )?;
        if hmac::verify(&self.journal_key, &bytes, &digest).is_err() {
            bail!("REQUEST_CONFLICT");
        }
        Ok(Some(status))
    }
    pub fn finish(&self, actor: &str, id: &str, result: &Value) -> Result<()> {
        self.conn.execute(
            "UPDATE requests SET status=?3 WHERE actor=?1 AND id=?2",
            params![actor, id, result["code"].as_str().unwrap_or("RECORDED")],
        )?;
        Ok(())
    }
    pub fn outcome(&self, actor: &str, id: &str) -> Result<Value> {
        Ok(self.conn.query_row("SELECT op,time,status FROM requests WHERE actor=?1 AND id=?2",params![actor,id],|r|Ok(json!({"op":r.get::<_,String>(0)?,"time":r.get::<_,u64>(1)?,"status":r.get::<_,String>(2)?}))).optional()?.ok_or_else(||anyhow::anyhow!("NOT_FOUND"))?)
    }
}

pub fn unseal(bytes: Vec<u8>, passphrase: &str) -> Result<Credentials> {
    let decoded =
        nyoru_vault::unlock(&bytes, passphrase).map_err(|_| anyhow::anyhow!("UNLOCK_FAILED"))?;
    Ok(serde_json::from_slice(&decoded)?)
}
