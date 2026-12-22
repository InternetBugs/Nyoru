//! 主机、传输记录、配对、记忆、转发与提醒的持久化。
use super::*;

impl Store {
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
        self.conn
            .execute("DELETE FROM transfers WHERE id=?1", [id])?;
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
    #[cfg(feature = "mesh-fixture")]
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
    #[cfg(feature = "mesh-fixture")]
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
    #[cfg(feature = "mesh-fixture")]
    pub fn peer_delete(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM peer_pairing WHERE id=1", [])?;
        Ok(())
    }
    /// Independent imports of the same verified login can share a stable record.
    /// An explicit second local entry or a re-add after deletion gets a fresh ID.
    pub fn assign_login_id(&self, host: &mut Host) -> Result<()> {
        if host.keychain || host.fingerprint.is_empty() {
            return Ok(());
        }
        let identity = serde_json::to_vec(&(
            host.host.to_ascii_lowercase(),
            host.port,
            &host.username,
            &host.fingerprint,
            &host.name,
            &host.jump,
        ))?;
        let id = format!("{:x}", Sha256::digest(identity))[..32].to_owned();
        let seen: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM hosts WHERE id=?1 UNION ALL SELECT 1 FROM forgotten WHERE id=?1)",
            [&id], |r|r.get(0))?;
        if !seen {
            host.id = id;
        }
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
    pub fn import_hosts(&self, hosts: &[Host]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for host in hosts {
            self.insert(host, None)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn set_sealed(&self, id: &str, sealed: Option<Vec<u8>>) -> Result<()> {
        ensure!(
            self.conn.execute(
                "UPDATE hosts SET sealed=?2 WHERE id=?1",
                params![id, sealed],
            )? == 1,
            "NOT_FOUND"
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
            "group" => Some(crate::catalog::group_name(&req["group"])?),
            "service" => Some(as_id(&req["service"])?),
            _ => {
                ensure!(
                    req["group"].is_null() && req["service"].is_null(),
                    "INVALID_ARGUMENT"
                );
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
    /// 覆写主机标签（已规范化的逗号分隔文本），空字符串清除标签。
    pub fn set_tags(&self, id: &str, tags: &str) -> Result<Value> {
        let mut host = self.host(id)?;
        host.tags = tags.to_owned();
        self.conn.execute(
            "UPDATE hosts SET profile=?2 WHERE id=?1",
            params![id, serde_json::to_string(&host)?],
        )?;
        Ok(json!({"id":id,"tags":host.tags}))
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
    /// 编辑已保存主机的资料。已有指纹不允许通过编辑改写（只能补写空指纹）。
    pub fn update_host(&self, updated: &Host) -> Result<Host> {
        let existing = self.host(&updated.id)?;
        ensure!(
            existing.fingerprint.is_empty() || existing.fingerprint == updated.fingerprint,
            "FINGERPRINT_CHANGED"
        );
        self.conn.execute(
            "UPDATE hosts SET profile=?2 WHERE id=?1",
            params![updated.id, serde_json::to_string(updated)?],
        )?;
        Ok(updated.clone())
    }
    pub fn dynamic_forward_insert(&self, id: &str, host_id: &str, listen_port: u16) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dynamic_forwards VALUES(?1,?2,?3,?4)",
            params![id, host_id, listen_port, unix()],
        )?;
        Ok(())
    }
    pub fn dynamic_forward_list(
        &self,
        host_id: Option<&str>,
    ) -> Result<Vec<(String, String, u16, u64)>> {
        let mut q = self.conn.prepare(
            "SELECT id,host_id,listen_port,created FROM dynamic_forwards \
             WHERE (?1 IS NULL OR host_id=?1) ORDER BY created",
        )?;
        let rows = q.query_map(params![host_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u16>(2)?,
                r.get::<_, u64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
    pub fn dynamic_forward_delete(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM dynamic_forwards WHERE id=?1", [id])?
            == 1)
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
        Ok(self
            .conn
            .execute("DELETE FROM forwards WHERE id=?1", [id])?
            == 1)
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
        Ok(self
            .conn
            .execute("DELETE FROM reverse_forwards WHERE id=?1", [id])?
            == 1)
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
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM reminders WHERE host_id=?1 AND title=?2 AND due=?3",
                params![host_id, title, due],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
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
        Ok(self
            .conn
            .execute("DELETE FROM reminders WHERE id=?1", [id])?
            == 1)
    }
}
