use std::{fs, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use nyoru_mesh::RelayServer;

#[derive(Debug, Parser)]
#[command(version, about = "Nyoru opaque TCP relay for paired device links")]
struct Args {
    /// Address reachable by both devices, for example 0.0.0.0:39463.
    #[arg(long, env = "NYORU_RELAY_LISTEN", default_value = "0.0.0.0:39463")]
    listen: SocketAddr,

    /// Shared relay ticket secret. It is never logged or included in the TLS stream.
    #[arg(
        long,
        env = "NYORU_RELAY_TOKEN",
        hide_env_values = true,
        conflicts_with = "token_file"
    )]
    token: Option<String>,

    /// Read the shared relay ticket secret from a private file.
    #[arg(
        long,
        env = "NYORU_RELAY_TOKEN_FILE",
        value_name = "PATH",
        conflicts_with = "token"
    )]
    token_file: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let token = match (args.token, args.token_file) {
        (Some(token), None) => token,
        (None, Some(path)) => fs::read_to_string(&path)
            .with_context(|| format!("read relay token file {}", path.display()))?,
        (Some(_), Some(_)) => unreachable!("clap prevents both relay token sources"),
        (None, None) => anyhow::bail!("NYORU_RELAY_TOKEN or NYORU_RELAY_TOKEN_FILE is required"),
    };
    let token = token.trim_end_matches(['\r', '\n']);
    ensure!(!token.trim().is_empty(), "relay token is required");
    let relay = RelayServer::bind(args.listen, token.as_bytes())
        .await
        .context("bind relay listener")?;
    eprintln!("nyoru-relay listening on {}", relay.local_addr()?);
    relay.run().await.context("relay stopped")
}
