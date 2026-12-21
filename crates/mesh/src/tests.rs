use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn only_explicit_local_or_private_addresses() {
    for addr in [
        "127.0.0.1:0",
        "[::1]:0",
        "10.1.1.2:1",
        "192.168.10.1:1",
        "172.16.0.1:1",
        "[fd01::1]:1",
    ] {
        assert!(check_address(addr.parse().unwrap()).is_ok());
    }
    for addr in [
        "0.0.0.0:0",
        "[::]:0",
        "192.0.2.1:1",
        "[2001:db8::1]:1",
        "[::ffff:192.0.2.1]:1",
    ] {
        assert_eq!(check_address(addr.parse().unwrap()), Err(Error::Address));
    }
}

#[test]
fn relay_ticket_rejects_invalid_route_and_empty_token() {
    let address = "127.0.0.1:4000".parse().unwrap();
    assert!(RelayTicket::new(address, "route with spaces", b"token").is_err());
    assert!(RelayTicket::new(address, "route", b"").is_err());
    assert!(RelayTicket::new(address, "route", b"token").is_ok());
}

async fn setup() -> Result<(Node, Node, Listener, Update)> {
    let a = Node::new("lab")?;
    let b = Node::new("lab")?;
    let scope = Scope::host("h").with_credential("selected");
    a.pair(b.anchor(), [scope.clone()])?;
    b.pair(a.anchor(), [scope])?;
    let socket = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    let update = Update::host("h", 1, vec![1]).with_credential("selected", vec![2; 32]);
    Ok((a, b, socket, update))
}

#[tokio::test]
async fn revocation_after_offer_cancels_pending_payload() -> Result<()> {
    let (a, b, listener, update) = setup().await?;
    let send_offer = async {
        let mut socket = a.peer()?.tls.connect(listener.local_addr()?).await?;
        wire::Header::new("lab", &update)
            .propose(&mut socket)
            .await?;
        b.revoke();
        Ok::<_, Error>(socket)
    };
    let (socket, received) = tokio::join!(send_offer, b.receive(&listener));
    drop(socket?);
    assert!(matches!(received, Err(Error::Revoked)));
    Ok(())
}

#[tokio::test]
async fn no_payload_leaves_before_approval_or_after_sender_revocation() -> Result<()> {
    let (a, b, listener, update) = setup().await?;
    let wait_for_close = async {
        let (tcp, _) = listener.0.accept().await?;
        let mut socket = b.peer()?.tls.accept(tcp).await?;
        let _offer = wire::Header::read(&mut socket).await?;
        a.revoke();
        // A byte here would be the first byte of host metadata.
        assert!(socket.read_u8().await.is_err());
        Ok::<_, Error>(())
    };
    let (sent, received) = tokio::join!(a.send(listener.local_addr()?, &update), wait_for_close);
    received?;
    assert_eq!(sent, Err(Error::Revoked));
    Ok(())
}

#[tokio::test]
async fn lost_ack_is_unknown_to_the_sender() -> Result<()> {
    let (a, b, listener, update) = setup().await?;
    let receive_without_ack = async {
        let (tcp, _) = listener.0.accept().await?;
        let mut socket = b.peer()?.tls.accept(tcp).await?;
        let header = wire::Header::read(&mut socket).await?;
        wire::respond(&mut socket, Ok(())).await?;
        let received = header.read_payload(&mut socket).await?;
        assert!(received.credential.is_some());
        Ok::<_, Error>(())
    };
    let (sent, received) =
        tokio::join!(a.send(listener.local_addr()?, &update), receive_without_ack);
    received?;
    assert_eq!(sent, Err(Error::Unknown));
    Ok(())
}

#[tokio::test]
async fn truncated_credential_does_not_consume_version() -> Result<()> {
    let (a, b, listener, update) = setup().await?;
    let addr = listener.local_addr()?;
    let interrupted = async {
        let mut socket = a.peer()?.tls.connect(addr).await?;
        wire::Header::new("lab", &update)
            .propose(&mut socket)
            .await?;
        socket.write_all(&update.metadata).await?;
        socket.flush().await?;
        Ok::<_, Error>(())
    };
    let (sent, received) = tokio::join!(interrupted, b.receive(&listener));
    sent?;
    assert!(matches!(received, Err(Error::Transport)));
    let (sent, received) = tokio::join!(a.send(addr, &update), b.receive(&listener));
    sent?;
    assert_eq!(received?.version, 1);
    Ok(())
}

#[tokio::test]
async fn explicit_relay_connects_when_direct_path_is_unavailable() -> Result<()> {
    let (a, b, _listener, update) = setup().await?;
    let relay = RelayServer::bind("127.0.0.1:0".parse().unwrap(), b"relay-test-token").await?;
    let relay_addr = relay.local_addr()?;
    let relay_task = tokio::spawn(relay.run());
    let ticket = RelayTicket::new(relay_addr, "lab-route", b"relay-test-token")?;

    let direct = a.send("127.0.0.1:1".parse().unwrap(), &update).await;
    assert!(matches!(direct, Err(Error::Transport | Error::Timeout)));
    let (sent, received) = tokio::join!(
        a.send_via_relay(&ticket, &update),
        b.receive_via_relay(&ticket)
    );
    sent?;
    assert_eq!(received?.metadata, vec![1]);
    relay_task.abort();
    Ok(())
}

#[tokio::test]
async fn relay_rejects_bad_ticket_without_consuming_the_route() -> Result<()> {
    let relay = RelayServer::bind("127.0.0.1:0".parse().unwrap(), b"test-secret").await?;
    let addr = relay.local_addr()?;
    let server = tokio::spawn(relay.run());
    let wrong = RelayTicket::new(addr, "shared", "wrong-secret")?;
    let ticket = RelayTicket::new(addr, "shared", "test-secret")?;
    let rejected = timeout(
        Duration::from_secs(2),
        relay::connect(&wrong, relay::Role::SyncSend),
    )
    .await;
    assert!(matches!(rejected, Ok(Err(Error::Authentication))));
    let (a, b, _, update) = setup().await?;
    let (sent, received) = tokio::join!(
        a.send_via_relay(&ticket, &update),
        b.receive_via_relay(&ticket)
    );
    sent?;
    assert_eq!(received?.version, 1);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn relay_waits_for_matching_role_before_starting_tls_timeout() -> Result<()> {
    let (a, b, _, update) = setup().await?;
    let relay = RelayServer::bind("127.0.0.1:0".parse().unwrap(), b"test-secret").await?;
    let ticket = RelayTicket::new(relay.local_addr()?, "shared", "test-secret")?;
    let server = tokio::spawn(relay.run());
    let send_later = async {
        tokio::time::sleep(IO_TIMEOUT + Duration::from_secs(1)).await;
        a.send_via_relay(&ticket, &update).await
    };
    // Both listeners can be enabled in the UI with a single route name.
    let (sent, received) = tokio::select! {
        _ = relay::connect(&ticket, relay::Role::RpcServe) => panic!("RPC matched a snapshot"),
        pair = async { tokio::join!(send_later, b.receive_via_relay(&ticket)) } => pair,
    };
    sent?;
    assert_eq!(received?.metadata, update.metadata);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn relay_rpc_keeps_the_end_to_end_protocol() -> Result<()> {
    let a = Node::new("lab")?;
    let b = Node::new("lab")?;
    a.pair_rpc(b.anchor())?;
    b.pair_rpc(a.anchor())?;
    let relay = RelayServer::bind("127.0.0.1:0".parse().unwrap(), b"rpc-relay-token").await?;
    let ticket = RelayTicket::new(relay.local_addr()?, "rpc-route", b"rpc-relay-token")?;
    let relay_task = tokio::spawn(relay.run());
    let request = b"{\"method\":\"observe\"}";
    let (reply, served) = tokio::join!(
        a.rpc_via_relay(&ticket, request),
        b.serve_rpc_via_relay(&ticket, |bytes| async move {
            if bytes == request {
                Ok(b"{\"ok\":true}".to_vec())
            } else {
                Err(Error::Denied)
            }
        })
    );
    served?;
    assert_eq!(reply?, b"{\"ok\":true}");
    relay_task.abort();
    Ok(())
}

#[test]
fn restored_identity_requires_matching_key_and_never_rewinds_versions() -> Result<()> {
    let node = Node::new("lab")?;
    let peer = Node::new("lab")?;
    let mut mixed = node.identity_material();
    mixed.private_key = peer.identity_material().private_key;
    assert!(matches!(
        Node::from_identity("lab", mixed),
        Err(Error::Identity)
    ));
    let restored = Node::from_identity("lab", node.identity_material())?;
    assert_eq!(restored.anchor(), node.anchor());
    restored.pair(peer.anchor(), [Scope::host("h")])?;
    restored.restore_version("h", 8)?;
    assert_eq!(restored.restore_version("h", 7), Err(Error::Replay));
    assert_eq!(restored.restore_version("other", 9), Err(Error::Denied));
    assert_eq!(restored.check_version("h", 8, false), Err(Error::Replay));
    Ok(())
}
