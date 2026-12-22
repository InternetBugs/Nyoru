//! Desktop MCP grants have a separate keyring namespace from SSH login credentials.
use anyhow::{Result, anyhow, ensure};
use sha2::{Digest, Sha256};
use std::path::Path;

fn entry(home: &Path, instance: &str) -> Result<keyring::Entry> {
    ensure!(
        (1..=96).contains(&instance.len())
            && instance
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "Invalid instance ID"
    );
    let path = home.canonicalize()?;
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(instance);
    keyring::Entry::new("Nyoru MCP v1", &format!("{:x}", digest.finalize()))
        .map_err(|_| anyhow!("MCP credential store unavailable"))
}

pub fn save(home: &Path, instance: &str, token: &str) -> Result<()> {
    ensure!(
        token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid Agent token"
    );
    entry(home, instance)?
        .set_secret(token.as_bytes())
        .map_err(|_| anyhow!("Cannot save MCP credential"))
}

pub fn load(home: &Path, instance: &str) -> Result<String> {
    let bytes = entry(home, instance)?
        .get_secret()
        .map_err(|_| anyhow!("Cannot read MCP credential. Reconnect in Nyoru."))?;
    String::from_utf8(bytes).map_err(|_| anyhow!("Invalid MCP credential"))
}

pub fn remove(home: &Path, instance: &str) -> Result<()> {
    match entry(home, instance)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(anyhow!("Cannot remove MCP credential")),
    }
}
