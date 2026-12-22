use super::*;
use std::collections::HashMap;
use zeroize::Zeroizing;

impl Store {
    pub fn insert_ssh_key(&self, key: &Value, sealed: &[u8]) -> Result<()> {
        let count = self.conn.execute(
            "INSERT INTO ssh_keys(id,name,algorithm,fingerprint,public_key,sealed)
             VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(fingerprint) DO NOTHING",
            params![
                key["id"].as_str(),
                key["name"].as_str(),
                key["algorithm"].as_str(),
                key["fingerprint"].as_str(),
                key["public_key"].as_str(),
                sealed,
            ],
        )?;
        ensure!(count == 1, "SSH_KEY_EXISTS");
        Ok(())
    }

    pub fn ssh_keys(&self) -> Result<Value> {
        let mut query = self.conn.prepare(
            "SELECT k.id,k.name,k.algorithm,k.fingerprint,k.public_key,count(h.host_id)
             FROM ssh_keys k LEFT JOIN host_ssh_keys h ON k.id=h.key_id
             GROUP BY k.id ORDER BY k.rowid DESC",
        )?;
        let rows = query.query_map([], |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)?,
                "algorithm": row.get::<_, String>(2)?, "fingerprint": row.get::<_, String>(3)?,
                "public_key": row.get::<_, String>(4)?, "host_count": row.get::<_, usize>(5)?,
            }))
        })?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    }

    pub fn ssh_key_secret(&self, id: &str) -> Result<Vec<u8>> {
        self.conn
            .query_row("SELECT sealed FROM ssh_keys WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("NOT_FOUND"))
    }

    pub fn rename_ssh_key(&self, id: &str, name: &str) -> Result<()> {
        let count = self
            .conn
            .execute("UPDATE ssh_keys SET name=?2 WHERE id=?1", params![id, name])?;
        ensure!(count == 1, "NOT_FOUND");
        Ok(())
    }

    pub fn delete_ssh_key(&self, id: &str) -> Result<()> {
        let used: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_ssh_keys WHERE key_id=?1)",
            [id],
            |r| r.get(0),
        )?;
        ensure!(!used, "SSH_KEY_IN_USE");
        ensure!(
            self.conn
                .execute("DELETE FROM ssh_keys WHERE id=?1", [id])?
                == 1,
            "NOT_FOUND"
        );
        Ok(())
    }

    pub fn host_keys(&self) -> Result<HashMap<String, (String, String)>> {
        let mut query = self
            .conn
            .prepare("SELECT host_id,key_id,name FROM host_ssh_keys JOIN ssh_keys ON key_id=id")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn host_key_id(&self, host: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT key_id FROM host_ssh_keys WHERE host_id=?1",
                [host],
                |r| r.get(0),
            )
            .optional()?)
    }

    // Store exactly one persistent credential source per host. The association is
    // local, separate from profile JSON used by host export and peer sync.
    pub fn save_login(
        &self,
        host: &Host,
        previous: Option<&Host>,
        key_id: Option<&str>,
        sealed: Option<Vec<u8>>,
        credential: &Credentials,
        save: Option<bool>,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        if previous.is_some() {
            self.update_host(host)?;
            self.set_sealed(&host.id, sealed)?;
            tx.execute("DELETE FROM host_ssh_keys WHERE host_id=?1", [&host.id])?;
        } else {
            self.insert(host, sealed)?;
        }
        if let Some(id) = key_id {
            let count = tx.execute(
                "INSERT INTO host_ssh_keys(host_id,key_id) SELECT ?1,id FROM ssh_keys WHERE id=?2",
                params![host.id, id],
            )?;
            ensure!(count == 1, "NOT_FOUND");
        }

        // A locked envelope may contain an absolute key path or interactive answers.
        // Record its portability while the credential is still available.
        let portable = matches!(
            credential,
            Credentials::Key { .. } | Credentials::Password { .. }
        );
        tx.execute(
            "INSERT OR REPLACE INTO circle_auth VALUES(?1,?2)",
            params![host.id, portable],
        )?;
        tx.execute("DELETE FROM circle_vault WHERE id=?1", [&host.id])?;
        self.remember_login(&host.id, credential, save)?;
        let had_platform = previous.is_some_and(|h| h.keychain);
        if !host.keychain && !had_platform {
            return Ok(tx.commit()?);
        }
        let old = if had_platform {
            nyoru_vault::platform_load(&host.id)?
        } else {
            None
        };
        if host.keychain {
            let bytes = Zeroizing::new(serde_json::to_vec(credential)?);
            nyoru_vault::platform_store(&host.id, &bytes)?;
        } else {
            nyoru_vault::platform_remove(&host.id)?;
        }
        if let Err(error) = tx.commit() {
            if let Some(bytes) = old {
                nyoru_vault::platform_store(&host.id, &bytes)?;
            } else {
                nyoru_vault::platform_remove(&host.id)?;
            }
            return Err(error.into());
        }
        Ok(())
    }
}
