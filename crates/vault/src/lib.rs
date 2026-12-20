//! Passphrase-protected binary age files for local credential storage.
//!
//! Both operations are blocking. Schedule them off the async runtime and limit
//! concurrency. Each scrypt operation can use around 128 MiB of working memory.
//! Callers own the borrowed inputs and are responsible for clearing them.

use std::io::Read;

use age::{DecryptError, Decryptor, scrypt, secrecy::SecretString};
use anyhow::{Result, anyhow, ensure};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const MAX_PLAIN_BYTES: usize = 1024 * 1024;
/// Bound the file read to this many bytes plus one to detect oversized files.
pub const MAX_CIPHER_BYTES: usize = MAX_PLAIN_BYTES + 4096;
const MAX_PASSPHRASE_BYTES: usize = 1024;
const HEADER_BUDGET: usize = 1024;
// Pin both directions to the same budget, independent of CPU speed at creation.
const WORK_FACTOR: u8 = 17;
const UNLOCK_FAILED: &str = "凭据解锁失败，口令错误或文件无效";
const KEYRING_SERVICE: &str = "Nyoru SSH credentials v1";
const KEYRING_USER_PREFIX: &str = "credential/";
const MAX_KEYRING_BYTES: usize = 512 * 1024;

fn secret(passphrase: &str) -> Result<SecretString> {
    ensure!(passphrase.len() <= MAX_PASSPHRASE_BYTES, "解锁口令过长");
    ensure!(!passphrase.trim().is_empty(), "解锁口令不能为空");
    Ok(SecretString::from(passphrase))
}

/// Encrypt up to 1 MiB with a user-supplied passphrase of at most 1024 UTF-8 bytes.
/// Leading and trailing spaces are significant. Blank passphrases are rejected.
pub fn seal(plain: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    ensure!(plain.len() <= MAX_PLAIN_BYTES, "凭据内容过大");
    let mut recipient = scrypt::Recipient::new(secret(passphrase)?);
    recipient.set_work_factor(WORK_FACTOR);
    let cipher = age::encrypt(&recipient, plain).map_err(|_| anyhow!("凭据加密失败"))?;
    ensure!(cipher.len() <= MAX_CIPHER_BYTES, "凭据文件过大");
    Ok(cipher)
}

/// Accept only binary age files with a single passphrase recipient.
/// No plaintext is returned until the entire stream has been authenticated.
pub fn unlock(cipher: &[u8], passphrase: &str) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(cipher.len() <= MAX_CIPHER_BYTES, "凭据文件过大");
    let passphrase = secret(passphrase)?;

    // Let age parse the header within a small budget before giving it the full
    // input. This also bounds work on malformed files with many recipient lines.
    let prefix = &cipher[..cipher.len().min(HEADER_BUDGET)];
    let header = Decryptor::new_buffered(prefix).map_err(|_| anyhow!(UNLOCK_FAILED))?;
    ensure!(header.is_scrypt(), UNLOCK_FAILED);
    let decryptor = if prefix.len() == cipher.len() {
        header
    } else {
        Decryptor::new_buffered(cipher).map_err(|_| anyhow!(UNLOCK_FAILED))?
    };

    let mut identity = scrypt::Identity::new(passphrase);
    identity.set_max_work_factor(WORK_FACTOR);
    let reader = decryptor
        .decrypt(std::iter::once(&identity as _))
        .map_err(|err| match err {
            DecryptError::ExcessiveWork { .. } => anyhow!("凭据文件的解锁计算量超限"),
            _ => anyhow!(UNLOCK_FAILED),
        })?;

    // A single allocation avoids leaving copies behind during buffer growth.
    // On a late authentication failure, the partial plaintext is wiped on drop.
    let mut plain = Zeroizing::new(Vec::with_capacity(cipher.len()));
    reader
        .take((MAX_PLAIN_BYTES + 1) as u64)
        .read_to_end(&mut plain)
        .map_err(|_| anyhow!(UNLOCK_FAILED))?;
    ensure!(plain.len() <= MAX_PLAIN_BYTES, "凭据内容过大");
    Ok(plain)
}
/// True only for a passphrase-sealed binary age file. Verifies the container
/// shape without the passphrase: a delegated stash device can confirm that
/// what it holds is ciphertext, and nothing here ever yields plaintext.
pub fn is_sealed(cipher: &[u8]) -> bool {
    if cipher.is_empty() || cipher.len() > MAX_CIPHER_BYTES {
        return false;
    }
    let prefix = &cipher[..cipher.len().min(HEADER_BUDGET)];
    Decryptor::new_buffered(prefix).is_ok_and(|header| header.is_scrypt())
}

/// A platform credential store is optional. The caller must surface an error
/// from this function as "not configured" and must not silently fall back to a
/// plaintext file or an application-managed copy.
pub fn platform_store_available() -> bool {
    keyring::Entry::store_status().is_ok()
}

fn keyring_entry(id: &str) -> Result<keyring::Entry> {
    ensure!(valid_keyring_id(id), "系统密钥库条目标识无效");
    keyring::Entry::new(KEYRING_SERVICE, &format!("{KEYRING_USER_PREFIX}{id}"))
        .map_err(|_| anyhow!("KEYCHAIN_UNAVAILABLE"))
}

fn valid_keyring_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Store one selected credential in the operating system credential store.
/// The value is binary because it is the private credential JSON, never a UI
/// token or a host profile.
pub fn platform_store(id: &str, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= MAX_KEYRING_BYTES, "凭据内容过大");
    let entry = keyring_entry(id)?;
    entry
        .set_secret(bytes)
        .map_err(|_| anyhow!("KEYCHAIN_WRITE_FAILED"))
}

/// Read one selected credential from the operating system credential store.
/// Missing entries are reported separately so the caller can keep the host
/// locked and explain that the store no longer contains the credential.
pub fn platform_load(id: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let entry = keyring_entry(id)?;
    match entry.get_secret() {
        Ok(bytes) => {
            ensure!(bytes.len() <= MAX_KEYRING_BYTES, "凭据内容过大");
            Ok(Some(Zeroizing::new(bytes)))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(anyhow!("KEYCHAIN_READ_FAILED")),
    }
}

/// Remove a selected credential. Forgetting a host should remove its platform
/// entry as well, while a missing entry is already in the desired state.
pub fn platform_remove(id: &str) -> Result<()> {
    let entry = keyring_entry(id)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(anyhow!("KEYCHAIN_DELETE_FAILED")),
    }
}
