//! Normalize local login keys using the same decoder as SSH authentication.
use anyhow::{Result, anyhow, ensure};
use russh::keys::{
    Algorithm, HashAlg, PrivateKey, PublicKey, decode_secret_key, ssh_key::LineEnding,
};
use zeroize::Zeroizing;

pub struct LoginKey {
    pub private: Zeroizing<String>,
    pub public: String,
    pub algorithm: String,
    pub fingerprint: String,
}

impl LoginKey {
    pub fn generate() -> Result<Self> {
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .map_err(|_| anyhow!("SSH_KEY_GENERATION_FAILED"))?;
        Self::from_key(key)
    }

    pub fn import(pem: &str, passphrase: Option<&str>) -> Result<Self> {
        ensure!(pem.len() <= 128 * 1024, "SSH_KEY_INVALID");
        let key = decode_secret_key(pem.trim_start_matches('\u{feff}'), passphrase)
            .map_err(|_| anyhow!("SSH_KEY_INVALID"))?;
        Self::from_key(key)
    }

    fn from_key(key: PrivateKey) -> Result<Self> {
        // Discard file comments before returning public material to the UI.
        let public = PublicKey::new(key.public_key().key_data().clone(), "");
        let private = key
            .to_openssh(LineEnding::LF)
            .map_err(|_| anyhow!("SSH_KEY_INVALID"))?;
        ensure!(
            !key.is_encrypted() && private.len() <= 128 * 1024,
            "SSH_KEY_INVALID"
        );
        Ok(Self {
            private,
            public: public
                .to_openssh()
                .map_err(|_| anyhow!("SSH_KEY_INVALID"))?,
            algorithm: public.algorithm().to_string(),
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        })
    }
}
