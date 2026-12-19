//! SQLite contains public profiles, token verifiers, evidence of requests and notes.
//! Live terminal buffers, unsealed keys, and SSH output never enter SQLite.
use crate::{Actor, Credentials, Host, as_id, invalid, text_field, unix};
use anyhow::{Result, bail, ensure};
use nyoru_protocol::new_secret;
use ring::hmac;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use subtle::ConstantTimeEq;

pub struct Store {
    conn: Connection,
    journal_key: hmac::Key,
    owner: String,
}

fn verifier(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

impl Store {
    pub fn open(home: &Path, owner: String, worker: &str, demo: bool) -> Result<Self> {
        let conn = Connection::open(home.join("workspace.sqlite3"))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;
        PRAGMA foreign_keys=ON;
        PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS env(id INTEGER PRIMARY KEY CHECK(id=1),demo INTEGER);
        CREATE TABLE IF NOT EXISTS hosts(id TEXT PRIMARY KEY, profile TEXT NOT NULL, sealed BLOB);
        CREATE TABLE IF NOT EXISTS forgotten(id TEXT PRIMARY KEY, deleted_at INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS agents(id TEXT PRIMARY KEY, label TEXT NOT NULL, mode TEXT NOT NULL, allowed TEXT NOT NULL, verifier TEXT NOT NULL UNIQUE, expires INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS notes(id TEXT PRIMARY KEY, host_id TEXT REFERENCES hosts(id) ON DELETE CASCADE, layer TEXT NOT NULL DEFAULT 'host' CHECK(layer IN ('global','group','host','service')), scope TEXT, body TEXT NOT NULL, author TEXT NOT NULL, confirmed INTEGER NOT NULL, created INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS provenance(note_id TEXT PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE, session_id TEXT, reviewer TEXT, reviewed_at INTEGER);
        CREATE TABLE IF NOT EXISTS requests(actor TEXT NOT NULL, id TEXT NOT NULL, digest BLOB NOT NULL, time INTEGER NOT NULL, op TEXT NOT NULL, status TEXT NOT NULL, PRIMARY KEY(actor,id));
        CREATE TABLE IF NOT EXISTS audit(id INTEGER PRIMARY KEY, actor TEXT NOT NULL, op TEXT NOT NULL, target TEXT NOT NULL, time INTEGER NOT NULL);")?;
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
        conn.execute("INSERT OR IGNORE INTO env VALUES(1,?1)", [demo])?;
        ensure!(
            conn.query_row("SELECT demo FROM env", [], |r| r.get::<_, bool>(0))? == demo,
            "Choose a separate data directory for demo mode"
        );
        Ok(Self {
            conn,
            owner,
            journal_key: hmac::Key::new(hmac::HMAC_SHA256, worker.as_bytes()),
        })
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
                id != "owner" && !id.starts_with("web-") && id != "demo",
                "INVALID_ARGUMENT"
            );
            let mode = text_field(req, "mode", 12)?;
            ensure!(matches!(mode, "observe" | "operate"), "INVALID_ARGUMENT");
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
        let exists=self.conn.query_row("SELECT EXISTS(SELECT 1 FROM agents,json_each(agents.allowed) j WHERE agents.id=?1 AND j.value=?2 AND revoked=0 AND expires>?3 AND (mode='operate' OR (?4=0 AND mode='observe')))",params![id,host,unix(),write],|r|r.get::<_,bool>(0))?;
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
