use super::*;

impl Store {
    pub fn paused_probes(&self) -> Result<std::collections::HashSet<String>> {
        let mut query = self.conn.prepare("SELECT host_id FROM paused_probes")?;
        let rows = query.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_probe_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        self.host(id)?;
        let sql = if enabled {
            "DELETE FROM paused_probes WHERE host_id=?1"
        } else {
            "INSERT OR IGNORE INTO paused_probes(host_id) VALUES(?1)"
        };
        self.conn.execute(sql, [id])?;
        Ok(())
    }

    pub fn public_status_get(&self) -> Result<Value> {
        let (enabled, interval_seconds) = self
            .conn
            .query_row(
                "SELECT enabled, interval_seconds FROM public_status_config WHERE id=1",
                [],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, u64>(1)?)),
            )
            .optional()?
            .unwrap_or((false, 30));
        let mut query = self
            .conn
            .prepare("SELECT host_id, label FROM public_status_hosts ORDER BY position")?;
        let hosts = query
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let label: String = row.get(1)?;
                Ok(json!({"host_id":id,"label":label}))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({
            "enabled": enabled && !hosts.is_empty(),
            "interval_seconds": interval_seconds,
            "hosts": hosts
        }))
    }

    pub fn public_status_set(&self, req: &Value) -> Result<Value> {
        let enabled = req["enabled"].as_bool().ok_or_else(invalid)?;
        let interval = req["interval_seconds"].as_u64().ok_or_else(invalid)?;
        ensure!((15..=3600).contains(&interval), "INVALID_ARGUMENT");
        let hosts = req["hosts"].as_array().ok_or_else(invalid)?;
        ensure!(
            hosts.len() <= 64 && (!enabled || !hosts.is_empty()),
            "INVALID_ARGUMENT"
        );

        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM public_status_hosts", [])?;
        for (position, entry) in hosts.iter().enumerate() {
            let id = as_id(&entry["host_id"])?;
            self.host(id)?;
            let label = entry["label"].as_str().ok_or_else(invalid)?;
            ensure!(
                !label.trim().is_empty()
                    && label.chars().count() <= 64
                    && !label.chars().any(char::is_control),
                "INVALID_ARGUMENT"
            );
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO public_status_hosts(host_id,label,position) VALUES(?1,?2,?3)",
                params![id, label.trim(), position],
            )?;
            ensure!(inserted == 1, "INVALID_ARGUMENT");
        }
        tx.execute(
            "INSERT INTO public_status_config(id,enabled,interval_seconds) VALUES(1,?1,?2)
             ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled, interval_seconds=excluded.interval_seconds",
            params![enabled, interval],
        )?;
        tx.commit()?;
        self.public_status_get()
    }
}
