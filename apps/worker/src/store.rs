//! SQLite contains public profiles, token verifiers, evidence of requests and notes.
//! Live terminal buffers, unsealed keys, and SSH output never enter SQLite.
use crate::{Actor, Credentials, Host, as_id, invalid, text_field, unix};
use anyhow::{Result, bail, ensure};
use nyoru_protocol::{new_secret, ok};
use ring::hmac;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;

pub struct Store {
    conn: Connection,
    journal_key: hmac::Key,
    owner: String,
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
pub(crate) struct PeerProgress {
    conn: Mutex<Connection>,
}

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
    pub fn open(home: &Path, owner: String, worker: &str) -> Result<Self> {
        let conn = Connection::open(home.join("workspace.sqlite3"))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;
        PRAGMA foreign_keys=ON;
        PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS hosts(id TEXT PRIMARY KEY, profile TEXT NOT NULL, sealed BLOB);
        CREATE TABLE IF NOT EXISTS forgotten(id TEXT PRIMARY KEY, deleted_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS agents(id TEXT PRIMARY KEY, label TEXT NOT NULL, mode TEXT NOT NULL, allowed TEXT NOT NULL, verifier TEXT NOT NULL UNIQUE, expires INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS notes(id TEXT PRIMARY KEY, host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE, layer TEXT NOT NULL DEFAULT 'host' CHECK(layer IN ('global','group','host','service')), scope TEXT, body TEXT NOT NULL, author TEXT NOT NULL, confirmed INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS provenance(note_id TEXT PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE, session_id TEXT, reviewer TEXT, reviewed_at INTEGER);
        CREATE TABLE IF NOT EXISTS requests(actor TEXT NOT NULL, id TEXT NOT NULL, digest BLOB NOT NULL, time INTEGER NOT NULL, op TEXT NOT NULL, status TEXT NOT NULL, PRIMARY KEY(actor,id));
        CREATE TABLE IF NOT EXISTS audit(id INTEGER PRIMARY KEY, actor TEXT NOT NULL, op TEXT NOT NULL, target TEXT NOT NULL, time INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS approvals(id TEXT PRIMARY KEY, agent TEXT NOT NULL, request TEXT NOT NULL, op TEXT NOT NULL, host_id TEXT, session_id TEXT, fp TEXT NOT NULL, snapshot TEXT NOT NULL, created INTEGER NOT NULL, expires INTEGER NOT NULL, status TEXT NOT NULL, result TEXT);
        CREATE TABLE IF NOT EXISTS recovery_config(id INTEGER PRIMARY KEY CHECK(id=1), workspace TEXT NOT NULL, devices TEXT NOT NULL, required INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS recovery_requests(workspace TEXT NOT NULL, intake TEXT NOT NULL, device TEXT NOT NULL, asker TEXT NOT NULL, created INTEGER NOT NULL, confirmed INTEGER NOT NULL DEFAULT 0, proof TEXT, PRIMARY KEY(workspace,intake));
        CREATE TABLE IF NOT EXISTS recovery_intakes(id TEXT PRIMARY KEY, workspace TEXT NOT NULL, device TEXT NOT NULL, created INTEGER NOT NULL, confirmed TEXT NOT NULL DEFAULT '[]', granted INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS recovery_claims(workspace TEXT NOT NULL, intake TEXT NOT NULL, device TEXT NOT NULL, granted_by TEXT NOT NULL, created INTEGER NOT NULL, PRIMARY KEY(workspace,intake));
        CREATE TABLE IF NOT EXISTS forwards(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, target_host TEXT NOT NULL, target_port INTEGER NOT NULL, listen_port INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS reverse_forwards(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, remote_port INTEGER NOT NULL, local_port INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS reminders(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, title TEXT NOT NULL, note TEXT, due INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS extensions(id TEXT PRIMARY KEY, name TEXT NOT NULL, allowed_ops TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS backup_config(id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL DEFAULT 0, dir TEXT NOT NULL DEFAULT '', interval_hours INTEGER NOT NULL DEFAULT 24, keep INTEGER NOT NULL DEFAULT 30, last_run INTEGER, last_result TEXT, last_path TEXT);
        CREATE TABLE IF NOT EXISTS transfers(id TEXT PRIMARY KEY, host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE, path TEXT NOT NULL, temp_path TEXT, upload INTEGER NOT NULL, size INTEGER NOT NULL, version TEXT, overwrite INTEGER NOT NULL, expected_sha256 TEXT, ranges TEXT NOT NULL, created INTEGER NOT NULL, committing INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS peer_pairing(id INTEGER PRIMARY KEY CHECK(id=1), workspace TEXT NOT NULL, host_id TEXT NOT NULL, peer_device TEXT NOT NULL, credential INTEGER NOT NULL, sync_anchor BLOB NOT NULL, rpc_anchor BLOB NOT NULL, imported_key INTEGER NOT NULL DEFAULT 0, sync_version INTEGER NOT NULL DEFAULT 0, rpc_sent INTEGER NOT NULL DEFAULT 0, rpc_received INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL); ")?;
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('transfers') WHERE name='committing')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            conn.execute("ALTER TABLE transfers ADD COLUMN committing INTEGER NOT NULL DEFAULT 0", [])?;
        }
        let peer_imported_key: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('peer_pairing') WHERE name='imported_key')",
            [],
            |row| row.get(0),
        )?;
        if !peer_imported_key {
            conn.execute(
                "ALTER TABLE peer_pairing ADD COLUMN imported_key INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        let peer_sync_version: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('peer_pairing') WHERE name='sync_version')",
            [],
            |row| row.get(0),
        )?;
        if !peer_sync_version {
            conn.execute(
                "ALTER TABLE peer_pairing ADD COLUMN sync_version INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        for column in ["rpc_sent", "rpc_received"] {
            let exists: bool = conn.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('peer_pairing') WHERE name='{column}')"
                ),
                [],
                |row| row.get(0),
            )?;
            if !exists {
                conn.execute(
                    &format!(
                        "ALTER TABLE peer_pairing ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
                    ),
                    [],
                )?;
            }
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
        let peer_progress = PeerProgress::open(home)?;
        Ok(Self {
            conn,
            owner,
            journal_key: hmac::Key::new(hmac::HMAC_SHA256, worker.as_bytes()),
            peer_progress,
        })
    }

    pub(crate) fn peer_progress(&self) -> Arc<PeerProgress> {
        self.peer_progress.clone()
    }

    pub fn authenticate(&self, token: &str, web: bool, req: &Value) -> Result<Actor> {
        ensure!(token.len() == 64, "FORBIDDEN");
        if bool::from(self.owner.as_bytes().ct_eq(token.as_bytes())) {
            ensure!(!web, "FORBIDDEN");
            let mut actor = Actor::owner();
            if let Some(view) = req.get("viewer") {
                actor.id = format!("owner@{}", as_id(view)?);
            }
            return Ok(actor);
        }
        let mut a = self
            .conn
            .query_row(
                "SELECT id,mode,allowed FROM agents WHERE verifier=?1 AND revoked=0 AND expires>?2",
                params![verifier(token), unix()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
        let local_web = a.1 == "browser";
        if local_web {
            a.0 = format!("owner@{}.{}", a.0, as_id(&req["viewer"])?);
        }
        Ok(Actor {
            id: a.0,
            owner: local_web,
            local: false,
            write: a.1 != "observe",
            approve: a.1 == "approve",
            hosts: serde_json::from_str(&a.2)?,
        })
    }

    pub fn grant(&self, req: &Value, browser: bool) -> Result<Value> {
        let (id, label, mode, ids) = if browser {
            (
                format!("web-{}", uuid::Uuid::new_v4()),
                "Web".to_owned(),
                "browser".to_owned(),
                vec![],
            )
        } else {
            let id = as_id(&req["id"])?;
            ensure!(
                id != "owner" && !id.starts_with("web-") && !id.starts_with("ext-"),
                "INVALID_ARGUMENT"
            );
            let mode = text_field(req, "mode", 12)?;
            ensure!(
                matches!(mode, "observe" | "operate" | "approve"),
                "INVALID_ARGUMENT"
            );
            let entries = req["host_ids"].as_array().ok_or_else(invalid)?;
            ensure!(
                !entries.is_empty() && entries.len() <= 256,
                "INVALID_ARGUMENT"
            );
            let mut ids = Vec::new();
            for v in entries {
                let id = as_id(v)?;
                self.host(id)?;
                ids.push(id.to_owned());
            }
            (
                id.to_owned(),
                text_field(req, "label", 80)?.to_owned(),
                mode.to_owned(),
                ids,
            )
        };
        let ttl = req["ttl_seconds"]
            .as_u64()
            .unwrap_or(if browser { 3600 } else { 604800 });
        ensure!(
            (1..=2592000).contains(&ttl) && (!browser || ttl <= 3600),
            "INVALID_ARGUMENT"
        );
        let expires = unix() + ttl;
        let token = new_secret();
        let inserted=self.conn.execute("INSERT OR IGNORE INTO agents(id,label,mode,allowed,verifier,expires) VALUES(?1,?2,?3,?4,?5,?6)",params![id,label,mode,serde_json::to_string(&ids)?,verifier(&token),expires])?;
        ensure!(inserted == 1, "DUPLICATE_ID");
        Ok(json!({"id":id,"token":token,"expires":expires}))
    }
    /// 审批快照绑定授权指纹：授权行任何变化（模式、范围、续期、撤销）都使其失配。
    pub fn grant_fingerprint(&self, id: &str) -> Result<Option<String>> {
        let row = self
            .conn
            .query_row(
                "SELECT mode,allowed,expires,revoked FROM agents WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u64>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.map(|(mode, allowed, expires, revoked)| {
            format!(
                "{:x}",
                Sha256::digest(format!("{id}|{mode}|{allowed}|{expires}|{revoked}").as_bytes())
            )
        }))
    }

    /// 从授权行重建代理身份，供批准后执行；撤销或过期即失效。
    pub fn agent_actor(&self, id: &str) -> Result<Actor> {
        let (mode, allowed) = self
            .conn
            .query_row(
                "SELECT mode,allowed FROM agents WHERE id=?1 AND revoked=0 AND expires>?2",
                params![id, unix()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("FORBIDDEN"))?;
        Ok(Actor {
            id: id.to_owned(),
            owner: false,
            local: false,
            write: mode != "observe",
            approve: mode == "approve",
            hosts: serde_json::from_str(&allowed)?,
        })
    }

    /// 逐项审批快照。result 是登记过的完整应答；approved 且 result 为空表示
    /// 执行中或结果失联，重取得到 RESULT_UNKNOWN。id 是 owner 面的复合编号。
    pub fn approval_create(
        &self,
        agent: &str,
        request: &str,
        op: &str,
        req: &Value,
        host_id: Option<&str>,
        session_id: Option<&str>,
        fp: &str,
        expires: u64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO approvals(id,agent,request,op,host_id,session_id,fp,snapshot,created,expires,status) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending')",
            params![
                format!("{agent}/{request}"),
                agent,
                request,
                op,
                host_id,
                session_id,
                fp,
                serde_json::to_string(req)?,
                unix(),
                expires
            ],
        )?;
        Ok(())
    }

    /// 代理按原 request_id 幂等重取：待决重发 pending，已决重放登记结果。
    pub fn approval_result(&self, agent: &str, request: &str) -> Result<Option<Value>> {
        let row = self
            .conn
            .query_row(
                "SELECT status,expires,result FROM approvals WHERE agent=?1 AND request=?2",
                params![agent, request],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((status, expires, result)) = row else {
            return Ok(None);
        };
        if status == "pending" {
            if expires <= unix() {
                let reply = crate::safe_error(anyhow::anyhow!("APPROVAL_EXPIRED"));
                self.conn.execute(
                    "UPDATE approvals SET status='expired',result=?3 WHERE agent=?1 AND request=?2 AND status='pending'",
                    params![agent, request, serde_json::to_string(&reply)?],
                )?;
                return Ok(Some(reply));
            }
            return Ok(Some(ok(json!({"pending":true,"request_id":request,"expires":expires}))));
        }
        Ok(Some(match result {
            Some(raw) => serde_json::from_str(&raw)
                .unwrap_or_else(|_| crate::safe_error(anyhow::anyhow!("SERVICE_ERROR"))),
            None => crate::safe_error(anyhow::anyhow!("RESULT_UNKNOWN")),
        }))
    }

    /// owner 面待审批清单，最新在前，附完整请求快照供核对。
    pub fn approval_list(&self) -> Result<Value> {
        let mut q = self.conn.prepare(
            "SELECT id,agent,op,host_id,session_id,created,expires,snapshot \
             FROM approvals WHERE status='pending' ORDER BY rowid DESC LIMIT 100",
        )?;
        let items = q
            .query_map([], |r| {
                Ok(json!({
                    "request_id": r.get::<_, String>(0)?,
                    "agent": r.get::<_, String>(1)?,
                    "op": r.get::<_, String>(2)?,
                    "host_id": r.get::<_, Option<String>>(3)?,
                    "session_id": r.get::<_, Option<String>>(4)?,
                    "created": r.get::<_, u64>(5)?,
                    "expires": r.get::<_, u64>(6)?,
                    "request": serde_json::from_str::<Value>(&r.get::<_, String>(7)?)
                        .unwrap_or(Value::Null),
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Value::Array(items))
    }

    /// 按 owner 面的复合编号取审批项。
    pub fn approval_fetch(&self, id: &str) -> Result<Option<Approval>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id,agent,request,op,host_id,session_id,fp,snapshot,expires,status,result \
                 FROM approvals WHERE id=?1",
                [id],
                |r| {
                    Ok(Approval {
                        id: r.get(0)?,
                        agent: r.get(1)?,
                        request: r.get(2)?,
                        op: r.get(3)?,
                        host_id: r.get(4)?,
                        session_id: r.get(5)?,
                        fp: r.get(6)?,
                        snapshot: r.get(7)?,
                        expires: r.get(8)?,
                        status: r.get(9)?,
                        result: r.get(10)?,
                    })
                },
            )
            .optional()?)
    }

    /// 待决项原子落决：只有第一个决定胜出并执行，重复决定走重放。
    pub fn approval_settle(&self, id: &str, status: &str, result: Option<&Value>) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE approvals SET status=?2,result=?3 WHERE id=?1 AND status='pending'",
            params![id, status, result.map(serde_json::to_string).transpose()?],
        )?;
        Ok(n == 1)
    }

    /// 决定后改写状态，供执行完成登记或 STALE 落账。
    pub fn approval_mark(&self, id: &str, status: &str, result: Option<&Value>) -> Result<()> {
        self.conn.execute(
            "UPDATE approvals SET status=?2,result=?3 WHERE id=?1",
            params![id, status, result.map(serde_json::to_string).transpose()?],
        )?;
        Ok(())
    }

    /// 执行完成后登记结果，状态保持 approved。
    pub fn approval_store_result(&self, id: &str, result: &Value) -> Result<()> {
        self.conn.execute(
            "UPDATE approvals SET result=?2 WHERE id=?1",
            params![id, serde_json::to_string(result)?],
        )?;
        Ok(())
    }

    pub fn agents(&self) -> Result<Value> {
        let mut q = self.conn.prepare(
            "SELECT id,label,mode,allowed,expires,revoked FROM agents ORDER BY rowid DESC",
        )?;
        let mut result = vec![];
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            result.push(json!({"id":row.get::<_,String>(0)?,"label":row.get::<_,String>(1)?,"mode":row.get::<_,String>(2)?,"host_ids":serde_json::from_str::<Value>(&row.get::<_,String>(3)?)?,"expires":row.get::<_,u64>(4)?,"revoked":row.get::<_,bool>(5)?}));
        }
        Ok(Value::Array(result))
    }
    pub fn recipient(&self, id: &str, host: &str, write: bool) -> Result<()> {
        if id == "owner" {
            return Ok(());
        }
        let exists=self.conn.query_row("SELECT EXISTS(SELECT 1 FROM agents,json_each(agents.allowed) j WHERE agents.id=?1 AND j.value=?2 AND revoked=0 AND expires>?3 AND (mode IN ('operate','approve') OR (?4=0 AND mode='observe')))",params![id,host,unix(),write],|r|r.get::<_,bool>(0))?;
        ensure!(exists, "RECIPIENT_DENIED");
        Ok(())
    }
    pub fn revoke(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn
                .execute("UPDATE agents SET revoked=1 WHERE id=?1", [id])?
                == 1,
            "NOT_FOUND"
        );
        Ok(())
    }
    // Q43 扩展：带固定 op 边界的外部程序身份。token 复用 agents 的 verifier
    // 机制（mode=operate、无主机授权、长期有效），op 边界记录在 extensions 表。
    pub fn extension_add(&self, name: &str, allowed_ops: &[String]) -> Result<Value> {
        let id = format!("ext-{}", uuid::Uuid::new_v4().simple());
        let token = new_secret();
        let expires = unix() + 315_360_000;
        self.conn.execute(
            "INSERT INTO agents(id,label,mode,allowed,verifier,expires) VALUES(?1,?2,'operate','[]',?3,?4)",
            params![id, name, verifier(&token), expires],
        )?;
        self.conn.execute(
            "INSERT INTO extensions(id,name,allowed_ops,enabled,created) VALUES(?1,?2,?3,1,?4)",
            params![id, name, serde_json::to_string(allowed_ops)?, unix()],
        )?;
        Ok(json!({"id":id,"token":token}))
    }
    pub fn extension_list(&self) -> Result<Value> {
        let mut q = self.conn.prepare(
            "SELECT id,name,allowed_ops,enabled,created FROM extensions ORDER BY rowid DESC",
        )?;
        let mut rows = q.query([])?;
        let mut items = vec![];
        while let Some(row) = rows.next()? {
            items.push(json!({
                "id":row.get::<_,String>(0)?,
                "name":row.get::<_,String>(1)?,
                "allowed_ops":serde_json::from_str::<Value>(&row.get::<_,String>(2)?)?,
                "enabled":row.get::<_,bool>(3)?,
                "created":row.get::<_,u64>(4)?,
            }));
        }
        Ok(json!({"items":items}))
    }
    pub fn extension_set(&self, id: &str, enabled: bool) -> Result<()> {
        ensure!(
            self.conn
                .execute("UPDATE extensions SET enabled=?2 WHERE id=?1", params![id, enabled])?
                == 1,
            "NOT_FOUND"
        );
        Ok(())
    }
    pub fn extension_remove(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn.execute("DELETE FROM extensions WHERE id=?1", [id])? == 1,
            "NOT_FOUND"
        );
        // 吊销同 id 的 agent 行：token 立即失效，authenticate 报 FORBIDDEN。
        self.conn.execute("UPDATE agents SET revoked=1 WHERE id=?1", [id])?;
        Ok(())
    }
    /// 扩展执行边界（dispatch 入口逐请求调用）：op 必须在该扩展声明的
    /// allowed_ops 内，且扩展处于启用状态；行不存在按 FORBIDDEN 处理。
    pub fn extension_gate(&self, id: &str, op: &str) -> Result<()> {
        let row = self
            .conn
            .query_row(
                "SELECT allowed_ops,enabled FROM extensions WHERE id=?1",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()?;
        let Some((ops, enabled)) = row else {
            bail!("FORBIDDEN")
        };
        ensure!(enabled, "EXTENSION_DISABLED");
        let ops: Vec<String> = serde_json::from_str(&ops)?;
        ensure!(ops.iter().any(|o| o == op), "FORBIDDEN");
        Ok(())
    }
    pub fn host(&self, id: &str) -> Result<Host> {
        let record = self
            .conn
            .query_row("SELECT profile FROM hosts WHERE id=?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        Ok(serde_json::from_str(
            &record.ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?,
        )?)
    }
    pub fn list_hosts(&self) -> Result<Vec<Host>> {
        let mut q = self
            .conn
            .prepare("SELECT profile FROM hosts ORDER BY rowid DESC")?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }
    pub fn transfer_insert(&self, transfer: &TransferRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO transfers(id,host_id,path,temp_path,upload,size,version,overwrite,expected_sha256,ranges,created)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                transfer.id,
                transfer.host_id,
                transfer.path,
                transfer.temp_path,
                transfer.upload,
                transfer.size,
                transfer.version,
                transfer.overwrite,
                transfer.expected_sha256,
                serde_json::to_string(&transfer.ranges)?,
                unix(),
            ],
        )?;
        Ok(())
    }
    pub fn transfer_update_ranges(&self, id: &str, ranges: &[(u64, u64)]) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE transfers SET ranges=?2 WHERE id=?1 AND committing=0",
                params![id, serde_json::to_string(ranges)?],
            )? == 1,
            "NOT_FOUND"
        );
        Ok(())
    }
    pub fn transfer_begin_commit(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE transfers SET committing=1 WHERE id=?1 AND committing=0 AND upload=1",
                [id],
            )? == 1,
            "RESULT_UNKNOWN"
        );
        Ok(())
    }
    pub fn transfer_delete(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM transfers WHERE id=?1", [id])?;
        Ok(())
    }
    pub fn transfers(&self) -> Result<Vec<TransferRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,host_id,path,temp_path,upload,size,version,overwrite,expected_sha256,ranges,committing
             FROM transfers WHERE host_id IN (SELECT id FROM hosts)",
        )?;
        let mut rows = stmt.query([])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            // Isolate a bad row, but propagate SQL errors from stepping the cursor.
            let decode = || -> Result<TransferRecord> {
                for col in [4, 7, 10] {
                    ensure!(matches!(row.get::<_, i64>(col)?, 0 | 1), "INVALID_ARGUMENT");
                }
                Ok(TransferRecord {
                    id: row.get(0)?,
                    host_id: row.get(1)?,
                    path: row.get(2)?,
                    temp_path: row.get(3)?,
                    upload: row.get(4)?,
                    size: row.get(5)?,
                    version: row.get(6)?,
                    overwrite: row.get(7)?,
                    expected_sha256: row.get(8)?,
                    ranges: serde_json::from_str(row.get_ref(9)?.as_str()?)?,
                    committing: row.get(10)?,
                })
            };
            match decode() {
                Ok(record) => records.push(record),
                Err(_) => eprintln!("ignoring malformed transfer record"),
            }
        }
        Ok(records)
    }
    pub fn peer_get(&self) -> Result<Option<PeerRecord>> {
        self.conn
            .query_row(
                "SELECT workspace,host_id,peer_device,credential,sync_anchor,rpc_anchor,imported_key,sync_version,rpc_sent,rpc_received
                 FROM peer_pairing WHERE id=1",
                [],
                |row| {
                    Ok(PeerRecord {
                        workspace: row.get(0)?,
                        host_id: row.get(1)?,
                        peer_device: row.get(2)?,
                        credential: row.get(3)?,
                        sync_anchor: row.get(4)?,
                        rpc_anchor: row.get(5)?,
                        imported_key: row.get(6)?,
                        sync_version: row.get(7)?,
                        rpc_sent: row.get(8)?,
                        rpc_received: row.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }
    pub fn peer_save(&self, peer: &PeerRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO peer_pairing(id,workspace,host_id,peer_device,credential,sync_anchor,rpc_anchor,imported_key,sync_version,rpc_sent,rpc_received,created)
             VALUES(1,?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(id) DO UPDATE SET workspace=excluded.workspace,host_id=excluded.host_id,
             peer_device=excluded.peer_device,credential=excluded.credential,sync_anchor=excluded.sync_anchor,
             rpc_anchor=excluded.rpc_anchor,imported_key=excluded.imported_key,sync_version=excluded.sync_version,
             rpc_sent=excluded.rpc_sent,rpc_received=excluded.rpc_received,created=excluded.created",
            params![
                peer.workspace,
                peer.host_id,
                peer.peer_device,
                peer.credential,
                peer.sync_anchor,
                peer.rpc_anchor,
                peer.imported_key,
                peer.sync_version,
                peer.rpc_sent,
                peer.rpc_received,
                unix(),
            ],
        )?;
        Ok(())
    }
    pub fn peer_delete(&self) -> Result<()> {
        self.conn.execute("DELETE FROM peer_pairing WHERE id=1", [])?;
        Ok(())
    }
    pub fn insert(&self, host: &Host, sealed: Option<Vec<u8>>) -> Result<()> {
        // A subsequent snapshot, even a newer one, cannot restore a deleted identity.
        let forgotten: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM forgotten WHERE id=?1)",
            [&host.id],
            |row| row.get(0),
        )?;
        ensure!(!forgotten, "PEER_CONFLICT");
        ensure!(
            self.conn.execute(
                "INSERT OR IGNORE INTO hosts VALUES(?1,?2,?3)",
                params![host.id, serde_json::to_string(host)?, sealed]
            )? == 1,
            "DUPLICATE_ID"
        );
        Ok(())
    }
    pub fn sealed(&self, id: &str) -> Result<Vec<u8>> {
        self.conn
            .query_row(
                "SELECT sealed FROM hosts WHERE id=?1 AND sealed IS NOT NULL",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))
    }
    pub fn delete(&self, id: &str) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        ensure!(
            tx.execute("DELETE FROM hosts WHERE id=?1", [id])? == 1,
            "NOT_FOUND"
        );
        tx.execute("INSERT INTO forgotten VALUES(?1,?2)", params![id, unix()])?;
        tx.commit()?;
        Ok(())
    }
    /// 某主机可见的记忆 = global 层 + 该主机所属 group 的 group 层 + 该主机的
    /// host 层；service 层只在点名同一服务时随行。返回项带 layer 与 scope 来源。
    pub fn notes(&self, id: &str, actor: &Actor, service: Option<&str>) -> Result<Value> {
        let group = self.host(id)?.group;
        let mut q=self.conn.prepare("SELECT n.id,n.body,n.author,n.confirmed,n.created,session_id,reviewer,reviewed_at,n.layer,n.scope FROM notes n LEFT JOIN provenance p ON n.id=p.note_id WHERE (n.layer='global' OR (n.layer='host' AND n.host_id=?1) OR (n.layer='group' AND n.scope=?2) OR (n.layer='service' AND n.scope=?3)) AND (n.confirmed=1 OR n.author=?4 OR ?5) ORDER BY n.rowid DESC LIMIT 100")?;
        let result=q.query_map(params![id,group,service,actor.id,actor.owner],|r|{
            let confirmed=r.get::<_,bool>(3)?;
            Ok(json!({"id":r.get::<_,String>(0)?,"text":r.get::<_,String>(1)?,"author":r.get::<_,String>(2)?,
                "confirmed":confirmed,"status":if confirmed {"approved"} else {"pending"},"version":1,
                "created":r.get::<_,u64>(4)?,"session_id":r.get::<_,Option<String>>(5)?,
                "reviewer":r.get::<_,Option<String>>(6)?,"reviewed_at":r.get::<_,Option<u64>>(7)?,
                "layer":r.get::<_,String>(8)?,"scope":r.get::<_,Option<String>>(9)?}))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Value::Array(result))
    }
    pub fn remember(&self, actor: &Actor, req: &Value) -> Result<Value> {
        let id = uuid::Uuid::new_v4().to_string();
        // host_id 始终是授权锚点；只有 host 层把它存成归属，其余层归属在 layer/scope。
        let host = as_id(&req["host_id"])?;
        let layer = req["layer"].as_str().unwrap_or("host");
        ensure!(
            matches!(layer, "global" | "group" | "host" | "service"),
            "INVALID_ARGUMENT"
        );
        let scope = match layer {
            "group" => Some(as_id(&req["group"])?),
            "service" => Some(as_id(&req["service"])?),
            _ => {
                ensure!(req["group"].is_null() && req["service"].is_null(), "INVALID_ARGUMENT");
                None
            }
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO notes(id,host_id,layer,scope,body,author,confirmed,created) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                id,
                if layer == "host" { Some(host) } else { None },
                layer,
                scope,
                text_field(req, "text", 4096)?,
                actor.id,
                actor.owner,
                unix()
            ],
        )?;
        tx.execute(
            "INSERT INTO provenance VALUES(?1,?2,?3,?4)",
            params![
                id,
                req["session_id"].as_str(),
                actor.owner.then_some(&actor.id),
                actor.owner.then(unix)
            ],
        )?;
        tx.commit()?;
        Ok(json!({"id":id,"confirmed":actor.owner,"layer":layer,"version":1}))
    }
    /// 分组只作为 group 层记忆的可见性聚合，不建新表；None 清除分组。
    pub fn set_group(&self, id: &str, group: Option<&str>) -> Result<Value> {
        let mut host = self.host(id)?;
        host.group = group.map(str::to_owned);
        self.conn.execute(
            "UPDATE hosts SET profile=?2 WHERE id=?1",
            params![id, serde_json::to_string(&host)?],
        )?;
        Ok(json!({"id":id,"group":host.group}))
    }
    /// 补写主机指纹：导入的主机初始为空，owner 独立核实后在解锁时写入。
    pub fn set_fingerprint(&self, id: &str, fingerprint: &str) -> Result<Host> {
        let mut host = self.host(id)?;
        host.fingerprint = fingerprint.to_owned();
        self.conn.execute(
            "UPDATE hosts SET profile=?2 WHERE id=?1",
            params![id, serde_json::to_string(&host)?],
        )?;
        Ok(host)
    }
    /// 覆写跳板链。环与自指在写入前由调用方校验，这里只存档。
    pub fn set_jump(&self, id: &str, jump: &[String]) -> Result<Value> {
        let mut host = self.host(id)?;
        host.jump = jump.to_vec();
        self.conn.execute(
            "UPDATE hosts SET profile=?2 WHERE id=?1",
            params![id, serde_json::to_string(&host)?],
        )?;
        Ok(json!({"id":id,"jump":jump}))
    }
    /// 本地端口转发档案。监听端口随 Worker 重启失效，live 状态以内存为准。
    pub fn forward_insert(
        &self,
        id: &str,
        host_id: &str,
        target_host: &str,
        target_port: u16,
        listen_port: u16,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO forwards VALUES(?1,?2,?3,?4,?5,?6)",
            params![id, host_id, target_host, target_port, listen_port, unix()],
        )?;
        Ok(())
    }
    pub fn forward_list(&self, host_id: &str) -> Result<Vec<(String, String, u16, u16)>> {
        let mut q = self.conn.prepare(
            "SELECT id,target_host,target_port,listen_port FROM forwards WHERE host_id=?1 ORDER BY created",
        )?;
        let rows = q.query_map([host_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u16>(2)?,
                r.get::<_, u16>(3)?,
            ))
        })?;
        let mut rows = rows;
        let mut out = Vec::new();
        while let Some(row) = rows.next() {
            out.push(row?);
        }
        Ok(out)
    }
    pub fn forward_delete(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM forwards WHERE id=?1", [id])? == 1)
    }
    /// 反向端口转发档案（-R）。服务端监听随 Worker 重启失效，live 以内存为准。
    /// host_id 为 None 时列出全部主机。
    pub fn reverse_forward_insert(
        &self,
        id: &str,
        host_id: &str,
        remote_port: u16,
        local_port: u16,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO reverse_forwards VALUES(?1,?2,?3,?4,?5)",
            params![id, host_id, remote_port, local_port, unix()],
        )?;
        Ok(())
    }
    pub fn reverse_forward_list(
        &self,
        host_id: Option<&str>,
    ) -> Result<Vec<(String, String, u16, u16, u64)>> {
        let mut q = self.conn.prepare(
            "SELECT id,host_id,remote_port,local_port,created FROM reverse_forwards \
             WHERE (?1 IS NULL OR host_id=?1) ORDER BY created",
        )?;
        let rows = q.query_map(params![host_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u16>(2)?,
                r.get::<_, u16>(3)?,
                r.get::<_, u64>(4)?,
            ))
        })?;
        let mut rows = rows;
        let mut out = Vec::new();
        while let Some(row) = rows.next() {
            out.push(row?);
        }
        Ok(out)
    }
    pub fn reverse_forward_delete(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM reverse_forwards WHERE id=?1", [id])? == 1)
    }
    /// 到期提醒（里程碑三）：凭据/续费等到期事项。同主机同 due 同
    /// title 重复保存幂等返回原 id；删除随 forget_host 由外键级联完成。
    pub fn reminder_save(
        &self,
        host_id: &str,
        title: &str,
        note: Option<&str>,
        due: u64,
    ) -> Result<String> {
        if let Some(id) = self.conn.query_row(
            "SELECT id FROM reminders WHERE host_id=?1 AND title=?2 AND due=?3",
            params![host_id, title, due],
            |r| r.get::<_, String>(0),
        ).optional()? {
            return Ok(id);
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.conn.execute(
            "INSERT INTO reminders VALUES(?1,?2,?3,?4,?5,?6)",
            params![id, host_id, title, note, due, unix()],
        )?;
        Ok(id)
    }
    /// 全部提醒按到期时间升序；note 空缺时返回空串（最小信息面）。
    pub fn reminder_list(&self) -> Result<Value> {
        let mut q = self.conn.prepare(
            "SELECT id,host_id,title,note,due,created FROM reminders ORDER BY due,created",
        )?;
        let rows = q.query_map([], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "host_id": r.get::<_, String>(1)?,
                "title": r.get::<_, String>(2)?,
                "note": r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                "due": r.get::<_, u64>(4)?,
                "created": r.get::<_, u64>(5)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(Value::Array(out))
    }
    pub fn reminder_delete(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM reminders WHERE id=?1", [id])? == 1)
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

    /// 联合恢复配置（单行）：devices 为 [{id,label}] JSON 数组。
    pub fn recovery_config(&self) -> Result<Option<(String, Value, u64)>> {
        let row = self
            .conn
            .query_row(
                "SELECT workspace,devices,required FROM recovery_config WHERE id=1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(match row {
            Some((w, d, r)) => Some((w, serde_json::from_str(&d)?, r)),
            None => None,
        })
    }
    pub fn recovery_config_set(&self, workspace: &str, devices: &Value, required: u64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recovery_config(id,workspace,devices,required) VALUES(1,?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET workspace=excluded.workspace,devices=excluded.devices,required=excluded.required",
            params![workspace, serde_json::to_string(devices)?, required],
        )?;
        Ok(())
    }
    /// 确认请求幂等登记：同一接入重复 ask 不覆盖既有记录。
    pub fn recovery_request_upsert(&self, workspace: &str, intake: &str, device: &str, asker: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recovery_requests(workspace,intake,device,asker,created,confirmed)
             VALUES(?1,?2,?3,?4,?5,0) ON CONFLICT(workspace,intake) DO NOTHING",
            params![workspace, intake, device, asker, unix()],
        )?;
        Ok(())
    }
    pub fn recovery_request(&self, workspace: &str, intake: &str) -> Result<Option<(String, bool, Option<Value>)>> {
        let row = self
            .conn
            .query_row(
                "SELECT device,confirmed,proof FROM recovery_requests WHERE workspace=?1 AND intake=?2",
                params![workspace, intake],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Option<String>>(2)?)),
            )
            .optional()?;
        let Some((device, confirmed, proof)) = row else {
            return Ok(None);
        };
        let proof = match proof {
            Some(raw) => Some(serde_json::from_str(&raw)?),
            None => None,
        };
        Ok(Some((device, confirmed, proof)))
    }
    pub fn recovery_request_confirm(&self, workspace: &str, intake: &str, proof: &Value) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE recovery_requests SET confirmed=1,proof=?3
                 WHERE workspace=?1 AND intake=?2 AND confirmed=0",
                params![workspace, intake, serde_json::to_string(proof)?],
            )? == 1,
            "RECOVERY_DUPLICATE"
        );
        Ok(())
    }
    /// 待本机 owner 确认的联合确认请求（最近 100 条）。
    pub fn recovery_requests(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace,intake,device,asker,created,confirmed
             FROM recovery_requests ORDER BY rowid DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(json!({
                "workspace": r.get::<_, String>(0)?,
                "intake": r.get::<_, String>(1)?,
                "device": r.get::<_, String>(2)?,
                "asker": r.get::<_, String>(3)?,
                "created": r.get::<_, u64>(4)?,
                "confirmed": r.get::<_, bool>(5)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(Value::Array(out))
    }
    pub fn recovery_intake_create(&self, id: &str, workspace: &str, device: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recovery_intakes(id,workspace,device,created) VALUES(?1,?2,?3,?4)",
            params![id, workspace, device, unix()],
        )?;
        Ok(())
    }
    pub fn recovery_intake(&self, id: &str) -> Result<Option<(String, String, Value, bool)>> {
        let row = self
            .conn
            .query_row(
                "SELECT workspace,device,confirmed,granted FROM recovery_intakes WHERE id=?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((workspace, device, confirmed, granted)) = row else {
            return Ok(None);
        };
        Ok(Some((workspace, device, serde_json::from_str(&confirmed)?, granted)))
    }
    /// 追加一条确认证明并返回最新确认列表；同一设备重复确认报错。
    pub fn recovery_intake_confirm(&self, id: &str, proof: &Value) -> Result<Value> {
        let tx = self.conn.unchecked_transaction()?;
        let raw = tx
            .query_row(
                "SELECT confirmed FROM recovery_intakes WHERE id=?1",
                params![id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))?;
        let mut list: Vec<Value> = serde_json::from_str(&raw)?;
        ensure!(
            !list.iter().any(|p| p["device"] == proof["device"]),
            "RECOVERY_DUPLICATE"
        );
        list.push(proof.clone());
        ensure!(
            tx.execute(
                "UPDATE recovery_intakes SET confirmed=?2 WHERE id=?1",
                params![id, serde_json::to_string(&list)?],
            )? == 1,
            "NOT_FOUND"
        );
        tx.commit()?;
        Ok(Value::Array(list))
    }
    pub fn recovery_intake_grant(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE recovery_intakes SET granted=1 WHERE id=?1 AND granted=0",
                params![id],
            )? == 1,
            "RECOVERY_GRANTED"
        );
        Ok(())
    }
    /// 本机发起的接入（最近 100 条）。
    pub fn recovery_intakes(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT id,workspace,device,created,confirmed,granted
             FROM recovery_intakes ORDER BY rowid DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |r| {
            let confirmed: String = r.get(4)?;
            let confirmed: Vec<String> =
                serde_json::from_str::<Value>(&confirmed).unwrap_or_default()
                    .as_array()
                    .map_or(Vec::new(), |list| {
                        list.iter()
                            .map(|p| p["device"].as_str().unwrap_or_default().to_owned())
                            .collect()
                    });
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "workspace": r.get::<_, String>(1)?,
                "device": r.get::<_, String>(2)?,
                "created": r.get::<_, u64>(3)?,
                "confirmed": confirmed,
                "granted": r.get::<_, bool>(5)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(Value::Array(out))
    }
    /// Q64 独立加密备份配置（单行）。last_* 只记录定时备份的最近一次
    /// 结果：last_run 为完成时刻的 Unix 秒，locked/ok/错误码由 nyorud 记入。
    pub fn backup_config(&self) -> Result<Value> {
        let row = self
            .conn
            .query_row(
                "SELECT enabled,dir,interval_hours,keep,last_run,last_result,last_path FROM backup_config WHERE id=1",
                [],
                |r| {
                    Ok(json!({
                        "enabled": r.get::<_, bool>(0)?,
                        "dir": r.get::<_, String>(1)?,
                        "interval_hours": r.get::<_, u64>(2)?,
                        "keep": r.get::<_, u64>(3)?,
                        "last_run": r.get::<_, Option<u64>>(4)?,
                        "last_result": r.get::<_, Option<String>>(5)?,
                        "last_path": r.get::<_, Option<String>>(6)?,
                    }))
                },
            )
            .optional()?;
        Ok(row.unwrap_or(json!({
            "enabled": false, "dir": "", "interval_hours": 24, "keep": 30,
            "last_run": null, "last_result": null, "last_path": null,
        })))
    }
    /// 更新备份配置的可编辑字段；record 只由定时器写入运行结果。
    pub fn backup_config_set(
        &self,
        enabled: Option<bool>,
        dir: Option<&str>,
        interval_hours: Option<u64>,
        keep: Option<u64>,
        record: Option<(&str, Option<&str>)>,
    ) -> Result<Value> {
        if let Some(hours) = interval_hours {
            ensure!((1..=8760).contains(&hours), "INVALID_ARGUMENT");
        }
        if let Some(keep) = keep {
            ensure!((1..=1000).contains(&keep), "INVALID_ARGUMENT");
        }
        // 未提供的字段必须保持原值：None 与显式 false/空串要区分，否则
        // 定时器的 record-only 写入会把整行重置回默认值。
        let updated = self.conn.execute(
            "UPDATE backup_config SET
                enabled=CASE WHEN ?5 THEN ?1 ELSE enabled END,
                dir=CASE WHEN ?6 THEN ?2 ELSE dir END,
                interval_hours=CASE WHEN ?7 THEN ?3 ELSE interval_hours END,
                keep=CASE WHEN ?8 THEN ?4 ELSE keep END
             WHERE id=1",
            params![
                enabled.unwrap_or(false),
                dir.unwrap_or(""),
                interval_hours.unwrap_or(24),
                keep.unwrap_or(30),
                enabled.is_some(),
                dir.is_some(),
                interval_hours.is_some(),
                keep.is_some()
            ],
        )?;
        if updated == 0 {
            self.conn.execute(
                "INSERT INTO backup_config(id,enabled,dir,interval_hours,keep)
                 VALUES(1,?1,?2,?3,?4)",
                params![
                    enabled.unwrap_or(false),
                    dir.unwrap_or(""),
                    interval_hours.unwrap_or(24),
                    keep.unwrap_or(30)
                ],
            )?;
        }
        if let Some((result, path)) = record {
            self.conn.execute(
                "UPDATE backup_config SET last_run=?1,last_result=?2,last_path=COALESCE(?3,last_path) WHERE id=1",
                params![unix(), result, path],
            )?;
        }
        self.backup_config()
    }
    /// 认领管理身份（同一接入重复 claim 幂等）。
    pub fn recovery_claim(&self, workspace: &str, intake: &str, device: &str, granted_by: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO recovery_claims(workspace,intake,device,granted_by,created)
             VALUES(?1,?2,?3,?4,?5)",
            params![workspace, intake, device, granted_by, unix()],
        )?;
        Ok(())
    }
    /// 本机已认领的管理身份（最近 100 条）。
    pub fn recovery_claims(&self) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            "SELECT workspace,intake,device,granted_by,created
             FROM recovery_claims ORDER BY rowid DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(json!({
                "workspace": r.get::<_, String>(0)?,
                "intake": r.get::<_, String>(1)?,
                "device": r.get::<_, String>(2)?,
                "granted_by": r.get::<_, String>(3)?,
                "created": r.get::<_, u64>(4)?,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(Value::Array(out))
    }
}

pub fn unseal(bytes: Vec<u8>, passphrase: &str) -> Result<Credentials> {
    let decoded =
        nyoru_vault::unlock(&bytes, passphrase).map_err(|_| anyhow::anyhow!("UNLOCK_FAILED"))?;
    Ok(serde_json::from_slice(&decoded)?)
}
