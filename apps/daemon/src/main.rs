//! One local IPC request per connection. Only the Worker owns SSH sessions.
mod relay;
mod web;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use clap::Parser;
use nyoru_protocol::{Listener, Service, create_private, default_home};
use serde_json::json;
use tokio::time::{Duration, MissedTickBehavior};

#[derive(Parser)]
#[command(version, about = "Nyoru local daemon. Start nyoru-worker first.")]
struct Args {
    /// Use the same private data directory as the running Worker.
    #[arg(long, env = "NYORU_HOME", hide_env_values = true)]
    data_dir: Option<PathBuf>,

    /// Enable HTTP on a numeric loopback address, e.g. 127.0.0.1:0.
    #[arg(long, value_parser = loopback, value_name = "IP:PORT")]
    web: Option<SocketAddr>,

    /// Serve SSH connector tools and optional public status without the browser workspace.
    #[arg(long, requires = "web")]
    agent_only: bool,

    /// Create a new file containing only the bound HTTP URL.
    #[arg(long, requires = "web", value_name = "FILE")]
    web_ready: Option<PathBuf>,

    /// Allow one exact HTTPS origin behind a reverse proxy preserving Host.
    #[arg(long, requires = "web", value_parser = web::trusted_origin, value_name = "HTTPS_ORIGIN")]
    trusted_origin: Option<String>,
}

fn loopback(value: &str) -> Result<SocketAddr, &'static str> {
    value
        .parse::<SocketAddr>()
        .ok()
        .filter(|addr| addr.ip().is_loopback())
        .ok_or("HTTP requires a numeric loopback IP and port")
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let args = Args::parse();
    let home = args.data_dir.unwrap_or_else(default_home);
    let relay = Arc::new(relay::Relay::connect(home.clone()).await?);
    let listener =
        Listener::bind(&home, Service::Daemon).context("Cannot bind local daemon IPC")?;
    let gateway = web::Gateway::new(args.trusted_origin, args.agent_only);
    if let Some(address) = args.web {
        let url = gateway
            .start(relay.clone(), address)
            .await
            .context("Cannot bind loopback HTTP")?;
        if let Some(path) = args.web_ready {
            create_private(&path, url.as_bytes())
                .context("Cannot create a new --web-ready file")?;
        } else {
            eprintln!("{url}");
        }
    }
    // Q64 定时备份：后台随 daemon 常驻，独立于 IPC 服务循环。
    tokio::spawn(backup_timer(relay.clone()));
    relay::serve(listener, relay, gateway).await
}

/// Q64 定时备份循环：分钟级轮询配置，到期且启用才动作。备份口令与
/// 保管口令同源（内存中最近一次 owner 解锁）；daemon 未见证解锁则记
/// last_result="locked" 跳过本轮。滚动删除在 worker 的导出侧完成。
async fn backup_timer(relay: Arc<relay::Relay>) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let unix =
        |start: std::time::SystemTime| start.elapsed().map(|d| d.as_secs()).unwrap_or(u64::MAX);
    loop {
        tick.tick().await;
        let config = relay.call(json!({"op":"backup_config_get"})).await;
        if config["ok"] != true {
            continue;
        }
        let d = &config["data"];
        if d["enabled"] != true {
            continue;
        }
        let Some(dir) = d["dir"].as_str() else {
            continue;
        };
        if dir.is_empty() {
            continue;
        }
        let hours = d["interval_hours"].as_u64().unwrap_or(24).clamp(1, 8760);
        let last = d["last_run"].as_u64().unwrap_or(0);
        let now = unix(std::time::SystemTime::UNIX_EPOCH);
        // 留 30 秒余量：分钟滴答略过整点也判定为到期。
        if now < last.saturating_add(hours * 3600).saturating_sub(30) {
            continue;
        }
        let Some(pass) = relay.vault().await else {
            relay
                .call(json!({
                    "op":"backup_config_set","request_id":format!("timer-{now}-locked"),
                    "record":{"result":"locked"},
                }))
                .await;
            continue;
        };
        let reply = relay
            .call(json!({
                "op":"backup_export","request_id":format!("timer-{now}"),
                "passphrase":pass,"vault_passphrase":pass,"dir":dir,
            }))
            .await;
        let record = if reply["ok"] == true {
            json!({"result":"ok","path":reply["data"]["path"].clone()})
        } else {
            json!({"result":reply["code"].as_str().unwrap_or("RESULT_UNKNOWN")})
        };
        relay
            .call(json!({
                "op":"backup_config_set","request_id":format!("timer-{now}-record"),
                "record":record,
            }))
            .await;
    }
}

#[cfg(test)]
mod tests;
