//! One local IPC request per connection. Only the Worker owns SSH sessions.
mod relay;
mod web;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use clap::Parser;
use nyoru_protocol::{Listener, Service, create_private, default_home};
use tokio::net::TcpListener;

#[derive(Parser)]
#[command(version, about = "Nyoru local daemon. Start nyoru-worker first.")]
struct Args {
    /// Use the same private data directory as the running Worker.
    #[arg(long, env = "NYORU_HOME", hide_env_values = true)]
    data_dir: Option<PathBuf>,

    /// Require a Worker already running in isolated demo mode.
    #[arg(long)]
    demo: bool,

    /// Enable HTTP on a numeric loopback address, e.g. 127.0.0.1:0.
    #[arg(long, value_parser = loopback, value_name = "IP:PORT")]
    web: Option<SocketAddr>,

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
    let relay = Arc::new(relay::Relay::connect(home.clone(), args.demo).await?);
    let listener =
        Listener::bind(&home, Service::Daemon).context("Cannot bind local daemon IPC")?;
    let ipc = relay::serve(listener, relay.clone());
    let Some(address) = args.web else {
        return ipc.await;
    };

    let socket = TcpListener::bind(address)
        .await
        .context("Cannot bind loopback HTTP")?;
    let local = socket.local_addr()?;
    let router = web::router(relay, local, args.trusted_origin);
    let url = format!("http://{local}");
    if let Some(path) = args.web_ready {
        create_private(&path, url.as_bytes()).context("Cannot create a new --web-ready file")?;
    } else {
        eprintln!("{url}");
    }
    tokio::select! {
        result = ipc => result,
        result = axum::serve(socket, router) => result.context("Loopback HTTP stopped"),
    }
}

#[cfg(test)]
mod tests;
