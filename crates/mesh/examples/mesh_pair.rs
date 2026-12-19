//! Two one-shot processes. Input is a verified public DER anchor encoded as Base64.
use std::{
    io::{self, BufRead, Read, Write},
    net::SocketAddr,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use nyoru_mesh::{Listener, Node, Scope, Update};
use zeroize::Zeroizing;

const HOST: &[u8] = br#"{"hostname":"test.invalid","port":22}"#;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 || !matches!(args[0].as_str(), "receive" | "send") {
        return Err("usage: mesh_pair <receive|send> <ip:port>".into());
    }
    let addr: SocketAddr = args[1].parse()?;
    let node = Node::new("p4-lab")?;
    let listener = if args[0] == "receive" {
        let listener = Listener::bind(addr).await?;
        println!("listening {}", listener.local_addr()?);
        Some(listener)
    } else {
        None
    };

    println!("anchor {}", STANDARD.encode(node.anchor()));
    println!("Paste the verified peer anchor (Base64 only) and press Enter.");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().take(8192).read_line(&mut line)?;
    let anchor = STANDARD.decode(line.trim())?;
    node.pair(&anchor, [Scope::host("h").with_credential("key-1")])?;

    if let Some(listener) = listener {
        let update = node.receive(&listener).await?;
        let credential = update.credential.ok_or("missing test credential")?;
        if update.metadata != HOST || update.version != 1 || credential.bytes.len() != 32 {
            return Err("unexpected test snapshot".into());
        }
        println!(
            "received host={} version={} credential={}",
            update.host_id, update.version, credential.id
        );
    } else {
        let mut selected = vec![0; 32];
        let mut control = Zeroizing::new(vec![0; 32]);
        getrandom::fill(&mut control)?;
        getrandom::fill(&mut selected)?;
        let update = Update::host("h", 1, HOST.to_vec()).with_credential("key-1", selected);
        node.send(addr, &update).await?;
        println!("sent host=h version=1 credential=key-1 local-only=control");
    }
    node.revoke();
    Ok(())
}
