use crate::{
    Actor, Credentials, as_id, invalid,
    store::{self, Store},
    text_field,
};
use anyhow::{Result, ensure};
use nyoru_ssh::{Auth, Config};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize, Clone)]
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
    /// 可选主机分组，缺省 null。group 层记忆按它聚合可见性。
    #[serde(default)]
    pub group: Option<String>,
}

pub fn endpoint(req: &Value) -> Result<(&str, u16)> {
    let host = text_field(req, "host", 253)?;
    ensure!(
        host.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-.:%_".contains(&c)),
        "INVALID_ARGUMENT"
    );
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
        let fingerprint = text_field(req, "fingerprint", 100)?;
        ensure!(
            fingerprint.starts_with("SHA256:") && fingerprint.len() == 50,
            "INVALID_ARGUMENT"
        );
        let tags = req["tags"].as_str().unwrap_or_default();
        ensure!(tags.len() <= 500, "INVALID_ARGUMENT");
        let group = match req.get("group") {
            None | Some(Value::Null) => None,
            Some(v) => Some(as_id(v)?.to_owned()),
        };
        Ok(Self {
            id: Uuid::new_v4().simple().to_string(),
            name: text_field(req, "name", 96)?.to_owned(),
            host: host.to_owned(),
            port,
            username: text_field(req, "username", 128)?.to_owned(),
            fingerprint: fingerprint.to_owned(),
            tags: tags.to_owned(),
            protected: false,
            group,
        })
    }
    pub fn public(&self, actor: &Actor, unlocked: bool) -> Value {
        let mut v = json!({"id":self.id,"name":self.name,"tags":self.tags,"unlocked":unlocked});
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
    pub fn ssh(&self, credential: &Credentials, cols: u16, rows: u16) -> Config {
        Config {
            host: self.host.clone(),
            port: self.port,
            user: self.username.clone(),
            fingerprint: self.fingerprint.clone(),
            cols,
            rows,
            auth: match credential {
                Credentials::Password { secret } => Auth::Password(secret.clone()),
                Credentials::Key { pem, passphrase } => Auth::PrivateKey {
                    pem: pem.clone(),
                    passphrase: passphrase.clone(),
                },
            },
        }
    }
}

pub fn credential(req: &Value) -> Result<Credentials> {
    let c: Credentials = serde_json::from_value(req["auth"].clone()).map_err(|_| invalid())?;
    match &c {
        Credentials::Password { secret } => ensure!(
            !secret.is_empty() && secret.len() <= 4096,
            "INVALID_ARGUMENT"
        ),
        Credentials::Key { pem, passphrase } => ensure!(
            pem.len() <= 128 * 1024
                && pem.contains("PRIVATE KEY")
                && passphrase.as_ref().is_none_or(|s| s.len() <= 4096),
            "INVALID_ARGUMENT"
        ),
    }
    Ok(c)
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
        let mut results = vec![];
        for host in self.store.list_hosts()? {
            if !actor.can_host(&host.id) {
                continue;
            }
            let id = &host.id;
            let mut item = host.public(actor, self.keys.contains_key(id));
            if req["op"] == "prepare" {
                item["memory"] = self.store.notes(id, actor, None)?;
                item["can_open"] = json!(actor.write && self.keys.contains_key(id));
            }
            if query.is_empty() || item.to_string().to_lowercase().contains(&query) {
                results.push(item);
            }
        }
        Ok(Value::Array(results))
    }
    pub fn config(&self, actor: &Actor, req: &Value) -> Result<Config> {
        let id = as_id(&req["host_id"])?;
        ensure!(actor.can_host(id) && actor.write, "FORBIDDEN");
        let host = self.store.host(id)?;
        let credential = self
            .keys
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("CREDENTIAL_REQUIRED"))?;
        let (cols, rows) = crate::session::size(req)?;
        Ok(host.ssh(credential, cols, rows))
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
