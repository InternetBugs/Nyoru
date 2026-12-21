//! Owner's command snippets, shared workspace-wide (not per host).
//! The table lives in the same workspace.sqlite3 as the main store but is
//! managed here; every access runs under the workspace mutex like other
//! local ops. `{{param}}` placeholders stay verbatim, the UI substitutes.
use crate::{as_id, invalid, text_field, unix};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;

pub struct Snippets {
    conn: Connection,
}

impl Snippets {
    pub fn open(home: &Path) -> Result<Self> {
        let conn = Connection::open(home.join("workspace.sqlite3"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS snippets(
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                body TEXT NOT NULL,
                updated INTEGER NOT NULL
            );",
        )?;
        Ok(Self { conn })
    }

    /// 按更新时间倒序，同一秒内后写入的在前，列表展示稳定。
    pub fn list(&self) -> Result<Value> {
        let mut q = self.conn.prepare(
            "SELECT id,name,body,updated FROM snippets ORDER BY updated DESC, rowid DESC",
        )?;
        let rows = q.query_map([], |r| {
            Ok(json!({
                "id": r.get::<_,String>(0)?,
                "name": r.get::<_,String>(1)?,
                "body": r.get::<_,String>(2)?,
                "updated_at": r.get::<_,u64>(3)?,
            }))
        })?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<Vec<_>>>()?))
    }

    pub fn save(&self, req: &Value) -> Result<Value> {
        let name = text_field(req, "name", 96)?;
        let body = req["body"].as_str().ok_or_else(invalid)?;
        ensure!(body.len() <= 65536, "INVALID_ARGUMENT");
        let updated = unix();
        let tx = self.conn.unchecked_transaction()?;
        // 名称是唯一键：重名时更新同名项而不是报错。
        let id = match req.get("id").filter(|v| !v.is_null()) {
            Some(value) => {
                let id = as_id(value)?.to_owned();
                // 先清掉占用同名但 id 不同的旧项，再改本项，避免唯一约束冲突。
                tx.execute(
                    "DELETE FROM snippets WHERE name=?1 AND id<>?2",
                    params![name, id],
                )?;
                ensure!(
                    tx.execute(
                        "UPDATE snippets SET name=?1,body=?2,updated=?3 WHERE id=?4",
                        params![name, body, updated, id],
                    )? == 1,
                    "SNIPPET_NOT_FOUND"
                );
                id
            }
            None => {
                match tx
                    .query_row(
                        "SELECT id FROM snippets WHERE name=?1",
                        params![name],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    // 无 id 且重名：只更新内容，保持原 id 不变。
                    Some(id) => {
                        tx.execute(
                            "UPDATE snippets SET body=?1,updated=?2 WHERE id=?3",
                            params![body, updated, id],
                        )?;
                        id
                    }
                    None => {
                        let id = uuid::Uuid::new_v4().simple().to_string();
                        tx.execute(
                            "INSERT INTO snippets VALUES(?1,?2,?3,?4)",
                            params![id, name, body, updated],
                        )?;
                        id
                    }
                }
            }
        };
        tx.commit()?;
        Ok(json!({"id":id,"updated_at":updated}))
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn
                .execute("DELETE FROM snippets WHERE id=?1", [id])?
                == 1,
            "SNIPPET_NOT_FOUND"
        );
        Ok(())
    }
}
