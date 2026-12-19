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
