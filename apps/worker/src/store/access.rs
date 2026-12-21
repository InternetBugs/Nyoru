//! 身份认证、授权、逐项审批与扩展开关。
use super::*;

impl Store {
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
            return Ok(Some(ok(
                json!({"pending":true,"request_id":request,"expires":expires}),
            )));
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
            self.conn.execute(
                "UPDATE extensions SET enabled=?2 WHERE id=?1",
                params![id, enabled]
            )? == 1,
            "NOT_FOUND"
        );
        Ok(())
    }
    pub fn extension_remove(&self, id: &str) -> Result<()> {
        ensure!(
            self.conn
                .execute("DELETE FROM extensions WHERE id=?1", [id])?
                == 1,
            "NOT_FOUND"
        );
        // 吊销同 id 的 agent 行：token 立即失效，authenticate 报 FORBIDDEN。
        self.conn
            .execute("UPDATE agents SET revoked=1 WHERE id=?1", [id])?;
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
}
