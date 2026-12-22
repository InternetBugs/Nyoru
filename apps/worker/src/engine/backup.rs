//! Q64 独立加密备份文件格式与目录滚动。
use super::*;

// ══ Q64 独立加密备份：.nyoru-backup 文件格式与目录滚动 ══
// 布局：b"NYORUBKP"(8B) + 版本(1B) + salt(16B) + nonce(12B) + AES-256-GCM
// 密文(负载 JSON+tag)。密钥 PBKDF2-HMAC-SHA256(口令, salt, 10 万轮, 32B)。
// 负载自带 format/version 字段，向后兼容按版本号判断。
pub(super) const BACKUP_MAGIC: &[u8; 8] = b"NYORUBKP";
pub(super) const BACKUP_VERSION: u8 = 1;
pub(super) const BACKUP_ROUNDS: u32 = 100_000;

pub(super) fn wall() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 公历日期（Howard Hinnant 算法）：Unix 天数 → (年, 月, 日)。
pub(super) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

/// UTC 时间戳，文件名即排序键：nyoru-backup-YYYYMMDDTHHMMSSZ.nyoru-backup。
pub(super) fn utc_stamp(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
}

pub(super) fn backup_key(passphrase: &str, salt: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0u8; 32]);
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(BACKUP_ROUNDS).expect("nonzero"),
        salt,
        passphrase.as_bytes(),
        &mut *key,
    );
    key
}

pub(super) fn backup_seal(payload: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    let rng = ring::rand::SystemRandom::new();
    let salt: [u8; 16] = ring::rand::generate::<[u8; 16]>(&rng)
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?
        .expose();
    let nonce: [u8; 12] = ring::rand::generate::<[u8; 12]>(&rng)
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?
        .expose();
    let key = backup_key(passphrase, &salt);
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key[..])
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let sealing = ring::aead::LessSafeKey::new(unbound);
    let mut buf = payload.to_vec();
    sealing
        .seal_in_place_append_tag(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::empty(),
            &mut buf,
        )
        .map_err(|_| anyhow::anyhow!("SERVICE_ERROR"))?;
    let mut out = Vec::with_capacity(8 + 1 + 16 + 12 + buf.len());
    out.extend_from_slice(BACKUP_MAGIC);
    out.push(BACKUP_VERSION);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// 魔数/版本不符、口令不对或密文损坏统一 BACKUP_DECRYPT，不区分细节。
pub(super) fn backup_open(file: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    ensure!(file.len() > 8 + 1 + 16 + 12, "BACKUP_DECRYPT");
    ensure!(
        file.starts_with(BACKUP_MAGIC) && file[8] == BACKUP_VERSION,
        "BACKUP_DECRYPT"
    );
    let salt = &file[9..25];
    let nonce: [u8; 12] = file[25..37]
        .try_into()
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    let key = backup_key(passphrase, salt);
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key[..])
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    let opening = ring::aead::LessSafeKey::new(unbound);
    let mut buf = file[37..].to_vec();
    let plain = opening
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::empty(),
            &mut buf,
        )
        .map_err(|_| anyhow::anyhow!("BACKUP_DECRYPT"))?;
    Ok(plain.to_vec())
}

/// 以私有权限写入备份，并用临时文件 + 硬链接完成同目录原子落盘。
/// 硬链接创建失败时不会覆盖同名旧备份，因此同一秒内的导出会顺延文件名。
pub(super) fn backup_write(dir: &str, bytes: &[u8], created: u64) -> Result<PathBuf> {
    let dir = Path::new(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir).map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    }

    let temp = dir.join(format!(
        ".nyoru-backup-{}-{}.tmp",
        utc_stamp(created),
        Uuid::new_v4().simple()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|_| anyhow!("BACKUP_WRITE_FAILED"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(_) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(&temp);
            return Err(anyhow!("BACKUP_WRITE_FAILED"));
        }
    }
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(anyhow!("BACKUP_WRITE_FAILED"));
    }
    drop(file);

    for offset in 0..1000u64 {
        let path = dir.join(format!(
            "nyoru-backup-{}.nyoru-backup",
            utc_stamp(created.saturating_add(offset))
        ));
        match std::fs::hard_link(&temp, &path) {
            Ok(()) => {
                if std::fs::remove_file(&temp).is_err() {
                    let _ = std::fs::remove_file(&path);
                    return Err(anyhow!("BACKUP_WRITE_FAILED"));
                }
                #[cfg(unix)]
                {
                    if let Ok(directory) = OpenOptions::new().read(true).open(dir) {
                        let _ = directory.sync_all();
                    }
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                match backup_create_new(&path, bytes) {
                    Ok(()) => {
                        if std::fs::remove_file(&temp).is_err() {
                            let _ = std::fs::remove_file(&path);
                            return Err(anyhow!("BACKUP_WRITE_FAILED"));
                        }
                        return Ok(path);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        let _ = std::fs::remove_file(&temp);
                        return Err(anyhow!("BACKUP_WRITE_FAILED"));
                    }
                }
            }
            Err(_) => {
                let _ = std::fs::remove_file(&temp);
                return Err(anyhow!("BACKUP_WRITE_FAILED"));
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(anyhow!("BACKUP_WRITE_FAILED"))
}

/// 硬链接不可用时的跨文件系统兜底。create_new 仍然保证不会覆盖旧文件，
/// 代价是目标文件本身不是原子替换，写入期间进程崩溃可能留下不完整文件。
pub(super) fn backup_create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// 目录滚动：只清理本产品命名（nyoru-backup-*.nyoru-backup）的文件，
/// 按文件名序保留最近 keep 个；删除失败留待下次备份再试。
pub(super) fn backup_retain(dir: &str, keep: usize) {
    let Ok(names) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<String> = names
        .flatten()
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("nyoru-backup-") && n.ends_with(".nyoru-backup"))
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort();
    for name in &files[..files.len() - keep] {
        let _ = std::fs::remove_file(Path::new(dir).join(name));
    }
}

/// 备份条目 → (Host, 凭据)。字段口径与 add_host/import 一致，坏行即坏文件。
pub(super) fn backup_entry(e: &Value) -> Result<(Host, crate::Credentials)> {
    let bad = || anyhow::anyhow!("BACKUP_DECRYPT");
    let id = as_id(&e["id"]).map_err(|_| bad())?;
    let cred: crate::Credentials =
        serde_json::from_value(e["secret"].clone()).map_err(|_| bad())?;
    catalog::validate_credential(&cred).map_err(|_| bad())?;
    let name = e["name"].as_str().ok_or_else(bad)?;
    ensure!(!name.is_empty() && name.len() <= 96, "BACKUP_DECRYPT");
    let host = e["host"].as_str().ok_or_else(bad)?;
    catalog::validate_endpoint_host(host).map_err(|_| bad())?;
    let username = e["username"].as_str().ok_or_else(bad)?;
    ensure!(
        !username.is_empty() && username.len() <= 128,
        "BACKUP_DECRYPT"
    );
    let port = e["port"]
        .as_u64()
        .filter(|p| (1..=65535).contains(p))
        .ok_or_else(bad)? as u16;
    let fingerprint = match e.get("fingerprint") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        _ => return Err(bad()),
    };
    ensure!(
        fingerprint.is_empty() || (fingerprint.starts_with("SHA256:") && fingerprint.len() == 50),
        "BACKUP_DECRYPT"
    );
    let tags = match e.get("tags") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        _ => return Err(bad()),
    };
    ensure!(tags.len() <= 500, "BACKUP_DECRYPT");
    let group = match e.get("group") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(catalog::group_name(v).map_err(|_| bad())?.to_owned()),
    };
    let jump: Vec<String> = match e.get("jump") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(list)) => {
            ensure!(list.len() <= 16, "BACKUP_DECRYPT");
            list.iter()
                .map(|v| Ok(as_id(v).map_err(|_| bad())?.to_owned()))
                .collect::<Result<_>>()?
        }
        _ => return Err(bad()),
    };
    Ok((
        Host {
            id: id.to_owned(),
            name: name.to_owned(),
            host: host.to_owned(),
            port,
            username: username.to_owned(),
            fingerprint: fingerprint.to_owned(),
            tags: tags.to_owned(),
            protected: false,
            keychain: false,
            group,
            jump,
        },
        cred,
    ))
}
