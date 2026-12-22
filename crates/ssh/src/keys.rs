//! Normalize local login keys using the same decoder as SSH authentication.
use anyhow::{Result, anyhow, ensure};
use russh::keys::{
    Algorithm, Certificate, HashAlg, PrivateKey, PublicKey, decode_secret_key, ssh_key::LineEnding,
};
use zeroize::Zeroizing;

pub struct LoginKey {
    pub private: Zeroizing<String>,
    pub public: String,
    pub certificate: Option<String>,
    pub algorithm: String,
    pub fingerprint: String,
}

impl LoginKey {
    pub fn generate() -> Result<Self> {
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .map_err(|_| anyhow!("SSH_KEY_GENERATION_FAILED"))?;
        Self::from_key(key, None)
    }

    pub fn import(
        pem: &str,
        passphrase: Option<&str>,
        public_key: Option<&str>,
        certificate: Option<&str>,
    ) -> Result<Self> {
        ensure!(pem.len() <= 128 * 1024, "SSH_KEY_INVALID");
        let key =
            decode_secret_key(pem.trim_start_matches('\u{feff}'), passphrase).map_err(|error| {
                match error {
                    russh::keys::Error::KeyIsEncrypted if passphrase.is_none() => {
                        anyhow!("SSH_KEY_PASSPHRASE_REQUIRED")
                    }
                    _ => anyhow!("SSH_KEY_INVALID"),
                }
            })?;
        if let Some(text) = public_key {
            let public = PublicKey::from_openssh(text.trim())
                .map_err(|_| anyhow!("SSH_PUBLIC_KEY_INVALID"))?;
            ensure!(
                public.key_data() == key.public_key().key_data(),
                "SSH_PUBLIC_KEY_INVALID"
            );
        }
        let certificate = certificate
            .map(|text| {
                let mut cert = user_certificate(text, &key)?;
                cert.set_comment("");
                cert.to_openssh()
                    .map_err(|_| anyhow!("SSH_CERTIFICATE_INVALID"))
            })
            .transpose()?;
        Self::from_key(key, certificate)
    }

    fn from_key(key: PrivateKey, certificate: Option<String>) -> Result<Self> {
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
            certificate,
            public: public
                .to_openssh()
                .map_err(|_| anyhow!("SSH_KEY_INVALID"))?,
            algorithm: public.algorithm().to_string(),
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        })
    }
}

pub(crate) fn user_certificate(text: &str, key: &PrivateKey) -> Result<Certificate> {
    let cert =
        Certificate::from_openssh(text.trim()).map_err(|_| anyhow!("SSH_CERTIFICATE_INVALID"))?;
    ensure!(
        cert.cert_type().is_user()
            && cert.public_key() == key.public_key().key_data()
            && cert.verify_signature().is_ok(),
        "SSH_CERTIFICATE_INVALID"
    );
    Ok(cert)
}
