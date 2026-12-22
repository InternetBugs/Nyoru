use crate::{
    Actor, Credentials, as_id, invalid,
    store::{self, Store},
    text_field,
};
use anyhow::{Result, bail, ensure};
use nyoru_ssh::{Auth, Config};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub fingerprint: String,
    pub tags: String,
    pub protected: bool,
    /// 凭据由本机操作系统密钥库保存。该字段只属于本机档案，发送同步
    /// 快照前必须清除，避免把对端误标成已配置。
    #[serde(default)]
    pub keychain: bool,
    /// 可选主机分组，缺省 null。group 层记忆按它聚合可见性。
    #[serde(default)]
    pub group: Option<String>,
    /// 跳板链：有序 host_id，自目标往前（首元素是离目标最近的跳板）。
    /// 缺省空链即直连。旧档案没有该字段时按空链读取。
    #[serde(default)]
    pub jump: Vec<String>,
}

pub fn validate_endpoint_host(host: &str) -> Result<()> {
    ensure!(
        !host.is_empty()
            && host.len() <= 253
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-.:%_".contains(&c)),
        "INVALID_ARGUMENT"
    );
    Ok(())
}

pub fn group_name(value: &Value) -> Result<&str> {
    let name = value.as_str().ok_or_else(invalid)?.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 96 && !name.contains(char::is_control),
        "INVALID_ARGUMENT"
    );
    Ok(name)
}

/// 规范化主机标签：逗号或中文逗号分隔，去空白、去重，最多 32 个、每个最多 48 字符。
/// 存储与线上格式保持逗号分隔字符串，兼容导入导出和旧档案。
pub fn tags_list(value: &Value) -> Result<String> {
    let raw = value.as_str().ok_or_else(invalid)?;
    let mut tags: Vec<&str> = Vec::new();
    for part in raw.split([',', '，']) {
        let tag = part.trim();
        if tag.is_empty() {
            continue;
        }
        ensure!(
            tag.chars().count() <= 48 && !tag.contains(char::is_control),
            "INVALID_ARGUMENT"
        );
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    ensure!(tags.len() <= 32, "INVALID_ARGUMENT");
    let joined = tags.join(",");
    ensure!(joined.len() <= 500, "INVALID_ARGUMENT");
    Ok(joined)
}

pub fn endpoint(req: &Value) -> Result<(&str, u16)> {
    let host = text_field(req, "host", 253)?;
    validate_endpoint_host(host)?;
    let port = if req.get("port").is_some() {
        req["port"].as_u64().ok_or_else(invalid)?
    } else {
        22
    };
    ensure!((1..=65535).contains(&port), "INVALID_ARGUMENT");
    Ok((host, port as u16))
}

impl Host {
    pub fn from_request(req: &Value) -> Result<Self> {
        let (host, port) = endpoint(req)?;
        // 手动添加可以省略指纹，和导入主机一样在首次连接时补写。
        let fingerprint = match req.get("fingerprint") {
            None => "",
            Some(Value::String(fp)) if fp.starts_with("SHA256:") && fp.len() == 50 => fp,
            _ => bail!("INVALID_ARGUMENT"),
        };
        let tags = match req.get("tags") {
            None | Some(Value::Null) => String::new(),
            Some(v) => tags_list(v)?,
        };
        let group = match req.get("group") {
            None | Some(Value::Null) => None,
            Some(v) => Some(group_name(v)?.to_owned()),
        };
        let jump = match req.get("jump") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(list)) => {
                ensure!(list.len() <= 16, "INVALID_ARGUMENT");
                let ids: Vec<String> = list
                    .iter()
                    .map(|v| as_id(v).map(|s| s.to_owned()))
                    .collect::<std::result::Result<_, _>>()?;
                ids
            }
            _ => bail!("INVALID_ARGUMENT"),
        };
        Ok(Self {
            id: Uuid::new_v4().simple().to_string(),
            name: text_field(req, "name", 96)?.to_owned(),
            host: host.to_owned(),
            port,
            username: text_field(req, "username", 128)?.to_owned(),
            fingerprint: fingerprint.to_owned(),
            tags,
            protected: false,
            keychain: req["system_keychain"].as_bool().unwrap_or(false),
            group,
            jump,
        })
    }
    pub fn public(&self, actor: &Actor, unlocked: bool) -> Value {
        // 对端无法核对指纹，核对前只向本机报告凭据已解锁。
        let unlocked = unlocked && (actor.local || !self.fingerprint.is_empty());
        let mut v = json!({"id":self.id,"name":self.name,"tags":self.tags,"group":self.group,"unlocked":unlocked});
        if actor.local {
            v.as_object_mut().unwrap().extend(
                serde_json::to_value(self)
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .clone(),
            );
        }
        v
    }
    pub fn ssh(&self, credential: &Credentials, cols: u16, rows: u16) -> Result<Config> {
        ensure!(!self.fingerprint.is_empty(), "FINGERPRINT_UNSET");
        Ok(Config {
            host: self.host.clone(),
            port: self.port,
            user: self.username.clone(),
            fingerprint: self.fingerprint.clone(),
            cols,
            rows,
            auth: match credential {
                Credentials::Password { secret } => Auth::Password(secret.clone()),
                Credentials::Key {
                    pem,
                    passphrase,
                    certificate,
                } => Auth::PrivateKey {
                    pem: pem.clone(),
                    passphrase: passphrase.clone(),
                    certificate: certificate.clone(),
                },
                Credentials::KeyFile { path, passphrase } => Auth::KeyFile {
                    path: path.clone(),
                    passphrase: passphrase.clone(),
                },
                Credentials::Agent => Auth::Agent,
                Credentials::KeyboardInteractive { answers } => Auth::KeyboardInteractive {
                    answers: answers.clone(),
                },
            },
        })
    }
}

pub fn credential(req: &Value) -> Result<Credentials> {
    let c: Credentials = serde_json::from_value(req["auth"].clone()).map_err(|_| invalid())?;
    validate_credential(&c)?;
    Ok(c)
}

pub fn validate_credential(c: &Credentials) -> Result<()> {
    match &c {
        Credentials::Password { secret } => ensure!(
            !secret.is_empty() && secret.len() <= 4096,
            "INVALID_ARGUMENT"
        ),
        Credentials::Key {
            pem,
            passphrase,
            certificate,
        } => ensure!(
            pem.len() <= 128 * 1024
                && pem.contains("PRIVATE KEY")
                && certificate
                    .as_ref()
                    .is_none_or(|s| !s.is_empty() && s.len() <= 128 * 1024)
                && passphrase.as_ref().is_none_or(|s| s.len() <= 4096),
            "INVALID_ARGUMENT"
        ),
        Credentials::KeyFile { path, passphrase } => ensure!(
            !path.is_empty()
                && path.len() <= 512
                && !path.contains('\0')
                && passphrase.as_ref().is_none_or(|s| s.len() <= 4096),
            "INVALID_ARGUMENT"
        ),
        Credentials::Agent => {}
        Credentials::KeyboardInteractive { answers } => ensure!(
            answers.len() <= 16 && answers.iter().all(|a| a.len() <= 1024),
            "INVALID_ARGUMENT"
        ),
    }
    Ok(())
}

pub struct Catalog {
    pub store: Store,
    pub keys: HashMap<String, Credentials>,
}
impl Catalog {
    pub fn list(&self, actor: &Actor, req: &Value) -> Result<Value> {
        let query = req["query"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let service = if req["op"] == "prepare" {
            match req.get("service") {
                None | Some(Value::Null) => None,
                Some(v) => Some(as_id(v)?),
            }
        } else {
            None
        };
        let mut results = vec![];
        let links = if actor.local {
            self.store.host_keys()?
        } else {
            HashMap::new()
        };
        let logins = if actor.local {
            self.store.login_revisions()?
        } else {
            HashMap::new()
        };
        for host in self.store.list_hosts()? {
            if !actor.can_host(&host.id) {
                continue;
            }
            let id = &host.id;
            let mut item = host.public(actor, self.keys.contains_key(id));
            if logins
                .get(id)
                .is_some_and(|v| v.starts_with(store::logins::SAVED))
            {
                item["saved_login"] = json!(true);
            }
            if let Some(key) = links.get(id) {
                item["ssh_key_id"] = json!(key.id);
                item["ssh_key_name"] = json!(key.name);
                if key.legacy {
                    item["ssh_key_legacy"] = json!(true);
                }
            }
            if req["op"] == "prepare" {
                item["memory"] = self.store.notes(id, actor, service)?;
                item["can_open"] = json!(
                    actor.write && !host.fingerprint.is_empty() && self.keys.contains_key(id)
                );
            }
            // Match only the fields an agent searches by, never serialized
            // response keys or IDs that happen to contain the query text.
            let mut haystack = format!(
                "{} {} {} {} {}",
                host.id, host.name, host.host, host.username, host.tags
            );
            if let Some(group) = &host.group {
                haystack.push(' ');
                haystack.push_str(group);
            }
            if let Some(service) = service {
                haystack.push(' ');
                haystack.push_str(service);
            }
            if query.is_empty() || haystack.to_lowercase().contains(&query) {
                results.push(item);
            }
        }
        Ok(Value::Array(results))
    }
    pub fn restore_saved_logins(&mut self) -> Result<()> {
        for (host, key) in self.store.host_keys()? {
            if !key.legacy
                && let Ok(Some(auth)) = self.store.open_ssh_key(&key.id)
            {
                self.keys.insert(host, auth);
            }
        }
        for (id, revision) in self.store.login_revisions()? {
            if revision.starts_with(store::logins::SAVED)
                && let Ok(Some(login)) = self.store.saved_login(&id)
                && let Ok(auth) = login.open(&id)
            {
                self.keys.insert(id, auth);
            }
        }
        Ok(())
    }
    /// Worker 启动时尝试恢复明确选择系统密钥库的凭据。平台密钥库
    /// 不存在、未登录或条目被删除时保持锁定，不能改用明文文件。
    pub fn restore_platform_credentials(&mut self) -> Result<()> {
        for host in self.store.list_hosts()? {
            if !host.keychain || host.protected || self.keys.contains_key(&host.id) {
                continue;
            }
            let Ok(Some(bytes)) = nyoru_vault::platform_load(&host.id) else {
                continue;
            };
            let Ok(credential) = serde_json::from_slice::<Credentials>(&bytes) else {
                continue;
            };
            if validate_credential(&credential).is_ok() {
                self.keys.insert(host.id, credential);
            }
        }
        Ok(())
    }
    /// 从请求取 (host_id, cols, rows)：终端与 exec 沿跳板链连接时共用。
    fn geometry(&self, req: &Value) -> Result<(String, u16, u16)> {
        let id = as_id(&req["host_id"])?;
        let (cols, rows) = crate::session::size(req)?;
        Ok((id.to_owned(), cols, rows))
    }
    /// 目标主机连同其跳板链的登录配置，按连接顺序（先离开本机的一跳在前）。
    /// 逐跳要求与目标同等的授权与已解锁凭据。
    pub fn chain(&self, actor: &Actor, req: &Value) -> Result<Vec<Config>> {
        let (id, cols, rows) = self.geometry(req)?;
        self.chain_for(actor, &id, cols, rows)
    }
    pub fn chain_for(&self, actor: &Actor, id: &str, cols: u16, rows: u16) -> Result<Vec<Config>> {
        ensure!(actor.can_host(id) && actor.write, "FORBIDDEN");
        let host = self.store.host(id)?;
        let mut chain = vec![];
        for jump in host.jump.iter().rev() {
            ensure!(actor.can_host(jump), "FORBIDDEN");
            let hop = self
                .store
                .host(jump)
                .map_err(|_| anyhow::anyhow!("INVALID_ARGUMENT"))?;
            let credential = self
                .keys
                .get(jump)
                .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?;
            chain.push(hop.ssh(credential, cols, rows)?);
        }
        let credential = self
            .keys
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?;
        chain.push(host.ssh(credential, cols, rows)?);
        Ok(chain)
    }
    /// probe 沿链探测用的跳板登录配置（不含目标）。jumps 顺序为连接顺序。
    pub fn hops(&self, actor: &Actor, jumps: &[String]) -> Result<Vec<Config>> {
        ensure!(jumps.len() <= 16, "INVALID_ARGUMENT");
        let mut chain = vec![];
        for id in jumps {
            ensure!(actor.can_host(id) && actor.write, "FORBIDDEN");
            let hop = self
                .store
                .host(id)
                .map_err(|_| anyhow::anyhow!("INVALID_ARGUMENT"))?;
            let credential = self
                .keys
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?;
            chain.push(hop.ssh(credential, 1, 1)?);
        }
        Ok(chain)
    }
}

static VAULT_LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
pub async fn seal(cred: Credentials, pass: Zeroizing<String>) -> Result<(Credentials, Vec<u8>)> {
    ensure!(
        pass.chars().count() >= 8 && pass.len() <= 1024,
        "INVALID_ARGUMENT"
    );
    let permit = VAULT_LIMIT.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _hold = permit;
        let serialized = Zeroizing::new(serde_json::to_vec(&cred)?);
        let encrypted =
            nyoru_vault::seal(&serialized, &pass).map_err(|_| anyhow::anyhow!("SEAL_FAILED"))?;
        Ok((cred, encrypted))
    })
    .await?
}

pub async fn unlock(data: Vec<u8>, pass: Zeroizing<String>) -> Result<Credentials> {
    let permit = VAULT_LIMIT.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _hold = permit;
        store::unseal(data, &pass)
    })
    .await?
}
