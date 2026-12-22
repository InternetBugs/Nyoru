//! 联合恢复与备份配置的持久化。
use super::*;

#[cfg(feature = "mesh-fixture")]
impl Store {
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
    pub fn recovery_config_set(
        &self,
        workspace: &str,
        devices: &Value,
        required: u64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recovery_config(id,workspace,devices,required) VALUES(1,?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET workspace=excluded.workspace,devices=excluded.devices,required=excluded.required",
            params![workspace, serde_json::to_string(devices)?, required],
        )?;
        Ok(())
    }
    /// 确认请求幂等登记：同一接入重复 ask 不覆盖既有记录。
    pub fn recovery_request_upsert(
        &self,
        workspace: &str,
        intake: &str,
        device: &str,
        asker: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO recovery_requests(workspace,intake,device,asker,created,confirmed)
             VALUES(?1,?2,?3,?4,?5,0) ON CONFLICT(workspace,intake) DO NOTHING",
            params![workspace, intake, device, asker, unix()],
        )?;
        Ok(())
    }
    pub fn recovery_request(
        &self,
        workspace: &str,
        intake: &str,
    ) -> Result<Option<(String, bool, Option<Value>)>> {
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
    pub fn recovery_request_confirm(
        &self,
        workspace: &str,
        intake: &str,
        proof: &Value,
    ) -> Result<()> {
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
        Ok(Some((
            workspace,
            device,
            serde_json::from_str(&confirmed)?,
            granted,
        )))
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
            let confirmed: Vec<String> = serde_json::from_str::<Value>(&confirmed)
                .unwrap_or_default()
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
}

impl Store {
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
}

#[cfg(feature = "mesh-fixture")]
impl Store {
    /// 认领管理身份（同一接入重复 claim 幂等）。
    pub fn recovery_claim(
        &self,
        workspace: &str,
        intake: &str,
        device: &str,
        granted_by: &str,
    ) -> Result<()> {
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
