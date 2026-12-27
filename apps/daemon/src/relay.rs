use std::{net::Ipv4Addr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use nyoru_protocol::{
    Envelope, Listener, Service, error, exchange, ok, owner_token, receive, secret_file, send,
};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{Mutex, Notify, Semaphore},
    time::timeout,
};

use crate::web::Gateway;

const MAX_IPC: usize = 4 * 1024 * 1024 - 1024;

pub struct Relay {
    home: PathBuf,
    worker: String,
    owner: String,
    /// Q64 定时备份要用的保管口令（最近一次 owner 解锁时旁听获得），
    /// 只存在内存，daemon 不落盘。
    vault: Mutex<Option<String>>,
    #[cfg(windows)]
    endpoint: String,
}

impl Relay {
    pub async fn connect(home: PathBuf) -> Result<Self> {
        let relay = Self {
            worker: secret_file(&home, "worker.token", false)
                .context("Start nyoru-worker first")?,
            owner: owner_token(&home).context("Missing Worker owner credential")?,
            vault: Mutex::new(None),
            #[cfg(windows)]
            endpoint: secret_file(&home, "endpoint.key", false)?,
            home,
        };
        // Worker 可能刚重启、尚未重新 bind IPC（残留 socket 会拒绝连接）。
        // whoami 是只读操作，传输失败（RESULT_UNKNOWN）时在时限内重试；
        // 明确的认证拒绝不重试，立即报错。
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let check = loop {
            let check = timeout(
                Duration::from_secs(8),
                relay.forward(&relay.owner, json!({"op":"whoami"}), false),
            )
            .await
            .context("Timeout checking Worker identity")?;
            if check["ok"] == true
                || check["code"] != "RESULT_UNKNOWN"
                || tokio::time::Instant::now() >= deadline
            {
                break check;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        ensure!(
            check["ok"] == true,
            "Could not authenticate to the running Worker"
        );
        Ok(relay)
    }

    fn local_secret(&self, token: &str) -> bool {
        let token = token.as_bytes();
        let local = self.owner.as_bytes().ct_eq(token) | self.worker.as_bytes().ct_eq(token);
        #[cfg(windows)]
        let local = local | self.endpoint.as_bytes().ct_eq(token);
        bool::from(local)
    }

    fn leaks_credential(&self, value: &Value, token: &str, web: bool) -> bool {
        let sensitive = |s: &str| {
            #[cfg(windows)]
            if s.contains(&self.endpoint) {
                return true;
            }
            s.contains(&self.owner) || s.contains(&self.worker) || s.contains(token)
        };
        match value {
            Value::String(s) => sensitive(s),
            Value::Array(values) => values.iter().any(|v| self.leaks_credential(v, token, web)),
            Value::Object(map) => map.iter().any(|(key, v)| {
                sensitive(key)
                    || (web
                        && matches!(
                            key.as_str(),
                            "token"
                                | "worker_token"
                                | "owner_token"
                                | "secret"
                                | "auth"
                                | "private_key"
                                | "pem"
                                | "passphrase"
                                | "password"
                        ))
                    || self.leaks_credential(v, token, web)
            }),
            _ => false,
        }
    }

    async fn local(self: &Arc<Self>, envelope: Envelope, gateway: &Gateway) -> Value {
        // The protocol sends empty/false defaults. Neither flag is client-controlled.
        if envelope.web || !envelope.worker_token.is_empty() {
            return error("FORBIDDEN", "Reserved IPC fields");
        }
        let request = envelope.request;
        let op = request["op"].as_str().unwrap_or_default();
        if matches!(op, "web_start" | "web_stop" | "web_status") {
            if !self.is_owner(&envelope.token) {
                return error("FORBIDDEN", "Only the local owner may control HTTP access");
            }
            if request.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "op" | "viewer" | "request_id"))
            }) {
                return error("INVALID_ARGUMENT", "Unexpected HTTP control parameter");
            }
            let url = match op {
                "web_start" => match gateway
                    .start(self.clone(), (Ipv4Addr::LOCALHOST, 0).into())
                    .await
                {
                    Ok(url) => Some(url),
                    Err(_) => return error("WEB_UNAVAILABLE", "Cannot start loopback HTTP"),
                },
                "web_stop" => {
                    gateway.stop().await;
                    // The desktop's viewer-scoped switch consumes the same URL
                    // object for all three operations. A plain stop returns null.
                    if request.get("viewer").is_none() {
                        return ok(Value::Null);
                    }
                    None
                }
                _ => gateway.status().await,
            };
            return ok(json!({"url":url}));
        }
        let affects_status = matches!(
            op,
            "public_status_set" | "monitor_set" | "forget_host" | "lock" | "unlock" | "edit_host"
        ) && self.is_owner(&envelope.token);
        let reply = self.forward(&envelope.token, request, false).await;
        if affects_status && (reply["ok"] == true || reply["code"] == "RESULT_UNKNOWN") {
            gateway.reload_status(self.clone()).await;
        }
        reply
    }

    fn is_owner(&self, token: &str) -> bool {
        bool::from(self.owner.as_bytes().ct_eq(token.as_bytes()))
    }
    /// 定时器专用内部通道：以 owner 面（非 web）转发一次 RPC；写操作
    /// 的 request_id 由调用方生成。
    pub async fn call(&self, request: Value) -> Value {
        self.forward(&self.owner, request, false).await
    }

    /// 内存中最近一次解锁用到的保管口令；daemon 未见证过解锁时为 None。
    pub async fn vault(&self) -> Option<String> {
        self.vault.lock().await.clone()
    }

    pub async fn browser(&self, token: &str, request: Value) -> Value {
        if self.local_secret(token)
            || matches!(
                request["op"].as_str(),
                Some("web_start" | "web_stop" | "web_status")
            )
        {
            return error("FORBIDDEN", "This action requires the local client");
        }
        self.forward(token, request, true).await
    }

    async fn forward(&self, token: &str, request: Value, web: bool) -> Value {
        if token.trim().is_empty() || token.len() > 512 {
            return error("UNAUTHORIZED", "Missing or invalid credential");
        }
        if matches!(
            request["op"].as_str(),
            Some("web_login" | "grant" | "shutdown" | "public_status_snapshot" | "public_status_get" | "public_status_set")
        ) && (web || !self.is_owner(token))
        {
            return error("FORBIDDEN", "This action requires the local owner");
        }
        if !request["op"].as_str().is_some_and(|op| !op.is_empty())
            || ["web", "worker_token", "token"]
                .iter()
                .any(|field| request.get(field).is_some())
        {
            return error(
                "INVALID_ARGUMENT",
                "Expected an RPC object without transport fields",
            );
        }
        // Q64：owner 在本地面提交的保管口令只旁听入内存，供定时备份
        // 使用；web 面与代理面不采集。
        if !web && self.is_owner(token) {
            if let Some(pass) = request["vault_passphrase"].as_str() {
                if !pass.is_empty() && pass.len() <= 1024 {
                    *self.vault.lock().await = Some(pass.to_owned());
                }
            }
        }
        let body = Envelope {
            token: token.to_owned(),
            request,
            worker_token: self.worker.clone(),
            web,
        };
        // A failed receive can follow a successful write. Never replay it.
        match exchange(&self.home, Service::Worker, body).await {
            Ok(reply) if reply["ok"].is_boolean() && !self.leaks_credential(&reply, token, web) => {
                reply
            }
            _ => error(
                "RESULT_UNKNOWN",
                "No confirmed Worker response. Check state and do not resend writes.",
            ),
        }
    }
}

pub async fn serve(mut listener: Listener, relay: Arc<Relay>, gateway: Gateway) -> Result<()> {
    let slots = Arc::new(Semaphore::new(64));
    let gateway = Arc::new(gateway);
    let stop = Arc::new(Notify::new());
    loop {
        let (mut channel, permit) = tokio::select! {
            biased;
            _ = stop.notified() => {
                gateway.stop().await;
                return Ok(());
            }
            next = async {
                let permit = slots.clone().acquire_owned().await?;
                Ok::<_, anyhow::Error>((listener.accept().await?, permit))
            } => next?,
        };
        let relay = relay.clone();
        let gateway = gateway.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let _slot = permit;
            let Ok(Ok(envelope)) = timeout(
                Duration::from_secs(8),
                receive::<Envelope>(&mut channel, MAX_IPC),
            )
            .await
            else {
                return;
            };
            let shutdown = envelope.request["op"] == "shutdown";
            let reply = relay.local(envelope, &gateway).await;
            let sent = matches!(
                timeout(Duration::from_secs(12), send(&mut channel, &reply)).await,
                Ok(Ok(()))
            );
            // Let the caller receive the Worker's final decision before exiting.
            // If it disconnected, keep the Daemon alive for a later status check.
            if sent && shutdown && reply["ok"] == true && reply["data"]["stopping"] == true {
                stop.notify_one();
            }
        });
    }
}
