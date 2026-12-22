use super::logins::{self, Login};
use super::*;
use std::collections::HashMap;
use zeroize::Zeroizing;

pub(crate) struct HostKey {
    pub id: String,
    pub name: String,
    pub legacy: bool,
}

fn key_scope(id: &str) -> String {
    format!("ssh-key/{id}")
}

fn open_key(id: &str, login: &Login) -> Result<Credentials> {
    let credential = login.open(&key_scope(id))?;
    ensure!(
        matches!(credential, Credentials::Key { .. }),
        "SSH_KEY_INVALID"
    );
    Ok(credential)
}

impl Store {
    pub fn insert_ssh_key(&self, key: &Value, credential: &Credentials) -> Result<()> {
        let id = as_id(&key["id"])?;
        let login = Login::new(&key_scope(id), credential)?;
        let tx = self.conn.unchecked_transaction()?;
        let count = tx.execute(
            "INSERT INTO ssh_keys(id,name,algorithm,fingerprint,public_key,sealed,revision)
             VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(fingerprint) DO NOTHING",
            params![
                id,
                key["name"].as_str(),
                key["algorithm"].as_str(),
                key["fingerprint"].as_str(),
                key["public_key"].as_str(),
                login.sealed,
                login.revision(),
            ],
        )?;
        ensure!(count == 1, "SSH_KEY_EXISTS");
        self.wrap_ssh_key(&tx, id, &login)?;
        Ok(tx.commit()?)
    }

    pub fn migrate_ssh_key(&self, id: &str, old: &[u8], credential: &Credentials) -> Result<()> {
        let login = Login::new(&key_scope(id), credential)?;
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE ssh_keys SET sealed=?3,revision=?4 WHERE id=?1 AND sealed=?2 AND revision IS NULL",
            params![id, old, login.sealed, login.revision()],
        )?;
        ensure!(changed == 1, "HOST_CHANGED");
        self.wrap_ssh_key(&tx, id, &login)?;
        tx.execute(
            "DELETE FROM circle_vault WHERE id IN (SELECT host_id FROM host_ssh_keys WHERE key_id=?1)",
            [id],
        )?;
        Ok(tx.commit()?)
    }

    // Keep a device wrapping for each ciphertext that can still be restored from the circle bin.
    fn wrap_ssh_key(&self, db: &Connection, id: &str, login: &Login) -> Result<()> {
        let wrapped = logins::encrypt(&self.login_key, &key_scope(id), &login.secret)?;
        db.execute(
            "INSERT OR REPLACE INTO ssh_key_wrappings VALUES(?1,?2)",
            params![login.revision(), wrapped],
        )?;
        Ok(())
    }

    pub(crate) fn ssh_key_secret(&self, id: &str, revision: &str) -> Result<Zeroizing<Vec<u8>>> {
        let wrapped: Vec<u8> = self
            .conn
            .query_row(
                "SELECT wrapped FROM ssh_key_wrappings WHERE revision=?1",
                [revision],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?;
        logins::decrypt(&self.login_key, &key_scope(id), &wrapped)
    }

    pub(crate) fn open_ssh_key(&self, id: &str) -> Result<Option<Credentials>> {
        let (sealed, revision) = self.ssh_key_envelope(id)?;
        let Some(revision) = revision else {
            return Ok(None);
        };
        let secret = self.ssh_key_secret(id, &revision)?;
        let login = Login { secret, sealed };
        ensure!(revision == login.revision(), "CREDENTIAL_REQUIRED");
        open_key(id, &login).map(Some)
    }

    pub(crate) fn receive_ssh_key(
        &self,
        db: &Connection,
        id: &str,
        value: &Value,
        secrets: &Value,
    ) -> Result<()> {
        let Some(revision) = value["revision"].as_str() else {
            return Ok(());
        };
        let login = Login::from_parts(value, revision, text_field(secrets, revision, 44)?)?;
        open_key(id, &login)?;
        self.wrap_ssh_key(db, id, &login)
    }

    pub fn ssh_keys(&self) -> Result<Value> {
        let mut query = self.conn.prepare(
            "SELECT k.id,k.name,k.algorithm,k.fingerprint,k.public_key,count(h.host_id),k.revision IS NULL
             FROM ssh_keys k LEFT JOIN host_ssh_keys h ON k.id=h.key_id
             GROUP BY k.id ORDER BY k.rowid DESC",
        )?;
        let rows = query.query_map([], |row| {
            let mut item = json!({
                "id": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)?,
                "algorithm": row.get::<_, String>(2)?, "fingerprint": row.get::<_, String>(3)?,
                "public_key": row.get::<_, String>(4)?, "host_count": row.get::<_, usize>(5)?,
            });
            if row.get::<_, bool>(6)? {
                item["legacy"] = json!(true);
            }
            Ok(item)
        })?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    }

    pub fn ssh_key_envelope(&self, id: &str) -> Result<(Vec<u8>, Option<String>)> {
        self.conn
            .query_row(
                "SELECT sealed,revision FROM ssh_keys WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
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

    pub fn host_keys(&self) -> Result<HashMap<String, HostKey>> {
        let mut query = self
            .conn
            .prepare("SELECT host_id,key_id,name,revision IS NULL FROM host_ssh_keys JOIN ssh_keys ON key_id=id")?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get(0)?,
                HostKey {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    legacy: row.get(3)?,
                },
            ))
        })?;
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
