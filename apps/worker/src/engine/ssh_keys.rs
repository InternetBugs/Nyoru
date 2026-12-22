use super::*;
use nyoru_ssh::keys::LoginKey;
use sha2::{Digest, Sha256};

pub(super) fn key_name(req: &Value) -> Result<&str> {
    let name = text_field(req, "name", 128)?.trim();
    ensure!(
        !name.is_empty() && !name.contains(char::is_control),
        "INVALID_ARGUMENT"
    );
    Ok(name)
}

fn optional_key_field(req: &Value, field: &str) -> Result<Option<String>> {
    if req[field].is_null() {
        return Ok(None);
    }
    let text = req[field].as_str().ok_or_else(invalid)?;
    ensure!(text.len() <= 128 * 1024, "INVALID_ARGUMENT");
    Ok((!text.trim().is_empty()).then(|| text.to_owned()))
}

pub(super) async fn create(state: &Shared, req: &Value, op: &str) -> Result<Value> {
    let name = if op == "ssh_key_import" && req["name"].is_null() {
        None
    } else {
        Some(key_name(req)?)
    };
    let mut key = if op == "ssh_key_import" {
        let pem = Zeroizing::new(text_field(req, "pem", 128 * 1024)?.to_owned());
        let original = req["passphrase"].as_str().filter(|s| !s.is_empty());
        ensure!(original.is_none_or(|p| p.len() <= 4096), "INVALID_ARGUMENT");
        let original = Zeroizing::new(original.map(str::to_owned));
        let public_key = optional_key_field(req, "public_key")?;
        let certificate = optional_key_field(req, "certificate")?;
        tokio::task::spawn_blocking(move || {
            LoginKey::import(
                &pem,
                original.as_deref(),
                public_key.as_deref(),
                certificate.as_deref(),
            )
        })
        .await??
    } else {
        tokio::task::spawn_blocking(LoginKey::generate).await??
    };
    let name = name.map(str::to_owned).unwrap_or_else(|| {
        format!(
            "{} · {:.12}",
            key.algorithm,
            key.fingerprint.trim_start_matches("SHA256:")
        )
    });
    let summary = json!({
        "id": format!("{:x}", Sha256::digest(key.fingerprint.as_bytes())), "name": name, "algorithm": key.algorithm,
        "fingerprint": key.fingerprint, "public_key": key.public, "host_count": 0,
    });
    let credential = Credentials::Key {
        pem: std::mem::take(&mut *key.private),
        passphrase: None,
        certificate: key.certificate,
    };
    state
        .lock()
        .await
        .catalog
        .store
        .insert_ssh_key(&summary, &credential)?;
    Ok(summary)
}

pub(super) fn selected(req: &Value) -> Result<Option<&str>> {
    if req["auth"]["kind"] != "saved_key" {
        return Ok(None);
    }
    ensure!(
        req["system_keychain"] != true
            && req["vault_passphrase"].as_str().is_none_or(str::is_empty),
        "INVALID_ARGUMENT"
    );
    Ok(Some(as_id(&req["auth"]["key_id"])?))
}

pub(super) async fn resolve(state: &Shared, req: &Value) -> Result<Credentials> {
    let Some(id) = selected(req)? else {
        return catalog::credential(req);
    };
    let bytes = {
        let w = state.lock().await;
        let db = &w.catalog.store;
        if let Some(credential) = db.open_ssh_key(id)? {
            return Ok(credential);
        }
        db.ssh_key_envelope(id)?.0
    };
    // Older entries can only be migrated after the owner has unlocked them once.
    let pass = Zeroizing::new(text_field(&req["auth"], "passphrase", 1024)?.to_owned());
    let cred = catalog::unlock(bytes.clone(), pass).await?;
    ensure!(matches!(cred, Credentials::Key { .. }), "SSH_KEY_INVALID");
    catalog::validate_credential(&cred)?;
    state
        .lock()
        .await
        .catalog
        .store
        .migrate_ssh_key(id, &bytes, &cred)?;
    Ok(cred)
}

pub(super) async fn save_login(
    state: &Shared,
    actor: &Actor,
    req: &Value,
    mut host: Host,
    previous: Option<(&Host, Option<String>, Option<String>)>,
    reauth: &Reauth<'_>,
) -> Result<Value> {
    let key_id = selected(req)?;
    let mut cred = resolve(state, req).await?;
    let pass = req["vault_passphrase"].as_str().filter(|s| !s.is_empty());
    let platform = req["system_keychain"] == true;
    let save = req
        .get("save_credential")
        .map(|v| v.as_bool().ok_or_else(invalid))
        .transpose()?;
    if save.is_some() {
        ensure!(
            !platform
                && pass.is_none()
                && key_id.is_none()
                && !matches!(cred, Credentials::KeyboardInteractive { .. }),
            "INVALID_ARGUMENT"
        );
    }
    ensure!(!platform || pass.is_none(), "INVALID_ARGUMENT");
    let replace = previous.is_none()
        || save.is_some()
        || key_id.is_some()
        || platform
        || pass.is_some()
        || req["clear_saved_credential"] == true;
    let mut sealed = None;
    if replace {
        host.protected = pass.is_some();
        host.keychain = platform;
        if let Some(pass) = pass {
            let (secret, bytes) = catalog::seal(cred, Zeroizing::new(pass.to_owned())).await?;
            cred = secret;
            sealed = Some(bytes);
        }
    }
    let mut w = state.lock().await;
    let db = &w.catalog.store;
    recheck(db, reauth, req)?;
    if previous.is_none() && matches!(cred, Credentials::Key { .. } | Credentials::Password { .. })
    {
        db.assign_login_id(&mut host)?;
    }
    validate_jump(db, &host.id, &host.jump)?;
    if let Some((old, old_key, revision)) = &previous {
        ensure!(
            db.host(&host.id)? == **old
                && db.host_key_id(&host.id)? == *old_key
                && db.login_revision(&host.id)? == *revision,
            "HOST_CHANGED"
        );
        ensure!(
            replace || (old_key.is_none() && revision.is_none()),
            "INVALID_ARGUMENT"
        );
    }
    if replace {
        db.save_login(
            &host,
            previous.map(|(old, ..)| old),
            key_id,
            sealed,
            &cred,
            save,
        )?;
    } else {
        db.update_host(&host)?;
    }
    w.circle.credential_changed(&host.id, &cred)?;
    w.catalog.keys.insert(host.id.clone(), cred);
    w.sftp_pool.invalidate();
    let mut result = host.public(actor, true);
    if save == Some(true) {
        result["saved_login"] = json!(true);
    }
    if let Some(id) = key_id {
        result["ssh_key_id"] = json!(id);
    }
    Ok(result)
}
