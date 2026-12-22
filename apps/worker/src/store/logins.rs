//! A saved login has its own random key. Only its device-wrapped copy enters SQLite.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    rand::{SecureRandom, SystemRandom},
};
use zeroize::Zeroizing;

pub(crate) const SAVED: &str = "saved:";
pub(crate) const TEMPORARY: &str = "temporary:";

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| invalid())?;
    Ok(bytes)
}

fn key(raw: &[u8]) -> Result<LessSafeKey> {
    let key = UnboundKey::new(&AES_256_GCM, raw).map_err(|_| invalid())?;
    Ok(LessSafeKey::new(key))
}

pub(super) fn device_key(home: &Path) -> Result<LessSafeKey> {
    let path = home.join("login.key");
    if !path.try_exists()? {
        let bytes = Zeroizing::new(random::<32>()?);
        nyoru_protocol::create_private(&path, bytes.as_ref())?;
    }
    key(&Zeroizing::new(std::fs::read(path)?))
}

pub(crate) fn encrypt(key: &LessSafeKey, id: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let nonce = random::<12>()?;
    let mut data = Zeroizing::new(plain.to_vec());
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(id.as_bytes()),
        &mut *data,
    )
    .map_err(|_| anyhow::anyhow!("SEAL_FAILED"))?;
    let mut blob = nonce.to_vec();
    blob.extend_from_slice(&data);
    Ok(blob)
}

pub(crate) fn decrypt(key: &LessSafeKey, id: &str, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(blob.len() >= 28, "CREDENTIAL_REQUIRED");
    let nonce = Nonce::try_assume_unique_for_key(&blob[..12]).map_err(|_| invalid())?;
    let mut data = Zeroizing::new(blob[12..].to_vec());
    let len = key
        .open_in_place(nonce, Aad::from(id.as_bytes()), &mut data)
        .map_err(|_| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?
        .len();
    data.truncate(len);
    Ok(data)
}

pub(crate) struct Login {
    pub(super) secret: Zeroizing<Vec<u8>>,
    pub(super) sealed: Vec<u8>,
}

impl Login {
    pub(super) fn new(id: &str, auth: &Credentials) -> Result<Self> {
        let secret = Zeroizing::new(random::<32>()?.to_vec());
        let plain = Zeroizing::new(serde_json::to_vec(auth)?);
        let sealed = encrypt(&key(&secret)?, id, &plain)?;
        Ok(Self { secret, sealed })
    }

    pub(crate) fn open(&self, id: &str) -> Result<Credentials> {
        let plain = decrypt(&key(&self.secret)?, id, &self.sealed)?;
        let auth = serde_json::from_slice(&plain).map_err(|_| invalid())?;
        crate::catalog::validate_credential(&auth)?;
        Ok(auth)
    }

    // Only for the authenticated circle credential channel, never a profile or a conflict record.
    pub(crate) fn packet(&self) -> Value {
        json!({"key":STANDARD.encode(&*self.secret),"sealed":STANDARD.encode(&self.sealed)})
    }

    pub(crate) fn receive(packet: &Value, revision: &str) -> Result<Self> {
        Self::from_parts(packet, revision, text_field(packet, "key", 44)?)
    }

    pub(super) fn from_parts(packet: &Value, revision: &str, secret: &str) -> Result<Self> {
        let secret = Zeroizing::new(STANDARD.decode(secret)?);
        let sealed = STANDARD.decode(text_field(packet, "sealed", 1024 * 1024)?)?;
        let login = Self { secret, sealed };
        ensure!(revision == login.revision(), "INVALID_ARGUMENT");
        Ok(login)
    }

    pub(super) fn revision(&self) -> String {
        format!("{SAVED}{:x}", Sha256::digest(&self.sealed))
    }
}

impl Store {
    pub(crate) fn login_revision(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT revision FROM saved_logins WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub(crate) fn saved_login(&self, id: &str) -> Result<Option<Login>> {
        let row = self
            .conn
            .query_row(
                "SELECT wrapped,sealed FROM saved_logins WHERE id=?1 AND wrapped IS NOT NULL",
                [id],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((wrapped, sealed)) = row else {
            return Ok(None);
        };
        let secret = decrypt(&self.login_key, id, &wrapped)?;
        Ok(Some(Login { secret, sealed }))
    }

    pub(crate) fn write_login(&self, id: &str, login: &Login) -> Result<()> {
        let wrapped = encrypt(&self.login_key, id, &login.secret)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO saved_logins VALUES(?1,?2,?3,?4)",
            params![id, login.revision(), wrapped, login.sealed],
        )?;
        Ok(())
    }

    pub(super) fn remember_login(
        &self,
        id: &str,
        auth: &Credentials,
        save: Option<bool>,
    ) -> Result<()> {
        match save {
            Some(true) => self.write_login(id, &Login::new(id, auth)?)?,
            Some(false) => {
                // Persist only the revision so a restart cannot resurrect the previous password.
                self.conn.execute(
                    "INSERT OR REPLACE INTO saved_logins VALUES(?1,?2,NULL,NULL)",
                    params![id, format!("{TEMPORARY}{}", uuid::Uuid::new_v4())],
                )?;
            }
            None => {
                self.conn
                    .execute("DELETE FROM saved_logins WHERE id=?1", [id])?;
            }
        }
        Ok(())
    }

    pub(crate) fn login_revisions(&self) -> Result<std::collections::HashMap<String, String>> {
        let mut q = self.conn.prepare("SELECT id,revision FROM saved_logins")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
