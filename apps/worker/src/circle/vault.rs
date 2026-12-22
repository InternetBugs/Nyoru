//! Device-local, opt-in unlock. Only the OS vault holds the wrapping key.
use super::*;
use crate::{
    Credentials,
    catalog::Catalog,
    engine::Workspace,
    store::logins::{decrypt, encrypt},
};
use ring::{
    aead::{AES_256_GCM, LessSafeKey, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::params;

fn account(circle: &Circle) -> String {
    format!("circle-{}", circle.device.id)
}

fn key(circle: &Circle) -> Result<LessSafeKey> {
    let raw = nyoru_vault::platform_load(&account(circle))?.context("KEYCHAIN_MISSING")?;
    let key =
        UnboundKey::new(&AES_256_GCM, &raw).map_err(|_| anyhow::anyhow!("KEYCHAIN_INVALID"))?;
    Ok(LessSafeKey::new(key))
}

fn seal(db: &Connection, key: &LessSafeKey, id: &str, auth: &Credentials) -> Result<()> {
    if !matches!(auth, Credentials::Key { .. } | Credentials::Password { .. }) {
        return Ok(());
    }
    // The library already protects this key for all of its bound hosts.
    if matches!(auth, Credentials::Key { .. })
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM host_ssh_keys h JOIN ssh_keys k ON k.id=h.key_id
            WHERE h.host_id=?1 AND k.revision IS NOT NULL)",
            [id],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    let data = Zeroizing::new(serde_json::to_vec(auth)?);
    let blob = encrypt(key, id, &data)?;
    db.execute(
        "INSERT OR REPLACE INTO circle_vault VALUES(?1,?2)",
        params![id, blob],
    )?;
    Ok(())
}

pub(super) fn store(circle: &Circle, id: &str, auth: &Credentials) -> Result<()> {
    seal(&circle.db, &key(circle)?, id, auth)
}

pub(super) fn configure(w: &mut Workspace, enabled: bool) -> Result<Value> {
    let c = &mut w.circle;
    let mut next = c.settings.clone();
    next.auto_unlock = enabled;
    if enabled {
        if nyoru_vault::platform_load(&account(c))?.is_none() {
            let mut random = Zeroizing::new([0u8; 32]);
            SystemRandom::new()
                .fill(random.as_mut())
                .map_err(|_| invalid())?;
            nyoru_vault::platform_store(&account(c), random.as_ref())?;
        }
        let wrapping = key(c)?;
        let choices = w.catalog.store.login_revisions()?;
        let tx = c.db.unchecked_transaction()?;
        for (id, auth) in &w.catalog.keys {
            if !choices.contains_key(id) {
                seal(&tx, &wrapping, id, auth)?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO circle VALUES(1,?1)",
            [serde_json::to_string(&next)?],
        )?;
        tx.commit()?;
        c.settings = next;
    } else {
        let tx = c.db.unchecked_transaction()?;
        tx.execute("DELETE FROM circle_vault", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO circle VALUES(1,?1)",
            [serde_json::to_string(&next)?],
        )?;
        tx.commit()?;
        c.settings = next;
        nyoru_vault::platform_remove(&account(c))?;
    }
    c.error = None;
    Ok(c.info())
}

impl Circle {
    pub(crate) fn credential_changed(&mut self, id: &str, auth: &Credentials) -> Result<()> {
        self.locked.remove(id);
        self.sent.retain(|(_, host), _| host != id);
        if self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM saved_logins WHERE id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            self.credential_versions.remove(id);
            return Ok(());
        }
        self.credential_versions
            .insert(id.to_owned(), Uuid::new_v4().to_string());
        self.db
            .execute("DELETE FROM circle_vault WHERE id=?1", [id])?;
        if self.settings.auto_unlock && store(self, id, auth).is_err() {
            self.error = Some("KEYCHAIN_UNAVAILABLE".into());
        }
        Ok(())
    }

    pub(crate) fn restore_credentials(&mut self, catalog: &mut Catalog) -> Result<()> {
        if !self.settings.auto_unlock {
            return Ok(());
        }
        let Ok(wrapping) = key(self) else {
            self.error = Some("KEYCHAIN_UNAVAILABLE".into());
            return Ok(());
        };
        let mut q = self.db.prepare("SELECT id,body FROM circle_vault")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let bytes = row.get::<_, Vec<u8>>(1)?;
            if catalog.keys.contains_key(&id) {
                continue;
            }
            if let Ok(plain) = decrypt(&wrapping, &id, &bytes)
                && let Ok(auth) = serde_json::from_slice::<Credentials>(&plain)
                && matches!(auth, Credentials::Key { .. } | Credentials::Password { .. })
                && crate::catalog::validate_credential(&auth).is_ok()
            {
                catalog.keys.insert(id, auth);
            }
        }
        Ok(())
    }
}
