use nyoru_mesh::{Error, Listener, MAX_RPC_REQUEST, MAX_RPC_RESPONSE, Node, Result, Scope, Update};
use tokio::{io::AsyncWriteExt, net::TcpStream};

async fn setup() -> Result<(Node, Node, Listener)> {
    let a = Node::new("lab")?;
    let b = Node::new("lab")?;
    a.pair_rpc(b.anchor())?;
    b.pair_rpc(a.anchor())?;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    Ok((a, b, listener))
}

async fn forbidden(_: Vec<u8>) -> Result<Vec<u8>> {
    panic!("unexpected dispatch")
}

#[tokio::test]
async fn opaque_rpc_round_trip_and_size_limits() -> Result<()> {
    let (a, b, listener) = setup().await?;
    let addr = listener.local_addr()?;
    assert_eq!(a.rpc(addr, &[]).await, Err(Error::Invalid));
    assert_eq!(
        a.rpc(addr, &vec![0; MAX_RPC_REQUEST + 1]).await,
        Err(Error::Invalid)
    );
    let request = vec![0xff; MAX_RPC_REQUEST];
    let (client, server) = tokio::join!(
        a.rpc(addr, &request),
        b.serve_rpc(&listener, |bytes| async move {
            assert!(bytes.len() == MAX_RPC_REQUEST && bytes.iter().all(|b| *b == 0xff));
            Ok(vec![0x80; MAX_RPC_RESPONSE])
        }),
    );
    server?;
    assert!(client? == vec![0x80; MAX_RPC_RESPONSE]);
    for len in [0, MAX_RPC_RESPONSE + 1] {
        let (client, server) = tokio::join!(
            a.rpc(addr, b"status"),
            b.serve_rpc(&listener, |_| async { Ok(vec![0; len]) }),
        );
        assert_eq!(client, Err(Error::Unknown));
        assert_eq!(server, Err(Error::Invalid));
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_calls_are_serialized_with_their_own_replies() -> Result<()> {
    let (a, b, listener) = setup().await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            b.serve_rpc(&listener, |mut request| async move {
                request.push(0);
                Ok(request)
            })
            .await?;
        }
        Ok::<_, Error>(())
    });
    let (first, second) = tokio::join!(a.rpc(addr, &[1]), a.rpc(addr, &[2]));
    assert_eq!(first?, [1, 0]);
    assert_eq!(second?, [2, 0]);
    server.await.unwrap()?;
    Ok(())
}

#[tokio::test]
async fn sync_and_rpc_are_separate_locally_and_during_tls_negotiation() -> Result<()> {
    let a = Node::new("lab")?;
    let b = Node::new("lab")?;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    let addr = listener.local_addr()?;
    a.pair_rpc(b.anchor())?;
    b.pair(a.anchor(), [Scope::host("h")])?;
    assert_eq!(
        a.pair(b.anchor(), [Scope::host("h")]),
        Err(Error::AlreadyPaired)
    );
    assert_eq!(b.pair_rpc(a.anchor()), Err(Error::AlreadyPaired));
    assert_eq!(b.rpc(addr, b"status").await, Err(Error::Denied));
    assert_eq!(b.serve_rpc(&listener, forbidden).await, Err(Error::Denied));
    let update = Update::host("h", 1, vec![1]);
    assert_eq!(a.send(addr, &update).await, Err(Error::Denied));
    assert!(matches!(a.receive(&listener).await, Err(Error::Denied)));
    let (sync, rpc) = tokio::join!(b.send(addr, &update), a.serve_rpc(&listener, forbidden));
    assert_eq!(sync, Err(Error::Authentication));
    assert_eq!(rpc, Err(Error::Authentication));
    let (rpc, sync) = tokio::join!(a.rpc(addr, b"status"), b.receive(&listener));
    assert_eq!(rpc, Err(Error::Authentication));
    assert!(matches!(sync, Err(Error::Authentication)));
    Ok(())
}

#[tokio::test]
async fn no_plaintext_or_unpaired_access_in_either_direction() -> Result<()> {
    let (a, b, listener) = setup().await?;
    let addr = listener.local_addr()?;
    let outsider = Node::new("lab")?;
    assert_eq!(outsider.rpc(addr, b"status").await, Err(Error::Unpaired));
    assert_eq!(
        outsider.serve_rpc(&listener, forbidden).await,
        Err(Error::Unpaired)
    );
    outsider.pair_rpc(a.anchor())?;
    let (client, server) = tokio::join!(
        a.rpc(addr, b"status"),
        outsider.serve_rpc(&listener, forbidden)
    );
    assert_eq!(client, Err(Error::Authentication));
    assert!(server.is_err());
    let (client, server) = tokio::join!(
        outsider.rpc(addr, b"status"),
        a.serve_rpc(&listener, forbidden)
    );
    assert!(client.is_err());
    assert_eq!(server, Err(Error::Authentication));
    let mut tcp = TcpStream::connect(addr).await?;
    tcp.write_all(br#"{"method":"status"}"#).await?;
    tcp.shutdown().await?;
    assert_eq!(
        b.serve_rpc(&listener, forbidden).await,
        Err(Error::Authentication)
    );
    Ok(())
}

#[tokio::test]
async fn different_workspaces_never_dispatch() -> Result<()> {
    let a = Node::new("lab")?;
    let b = Node::new("other")?;
    a.pair_rpc(b.anchor())?;
    b.pair_rpc(a.anchor())?;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    let (client, server) = tokio::join!(
        a.rpc(listener.local_addr()?, b"status"),
        b.serve_rpc(&listener, forbidden)
    );
    assert_eq!(client, Err(Error::Denied));
    assert_eq!(server, Err(Error::Denied));
    Ok(())
}

#[tokio::test]
async fn revocation_cancels_pending_handler_and_closes_pairing() -> Result<()> {
    let (a, b, listener) = setup().await?;
    let addr = listener.local_addr()?;
    let (client, server) = tokio::join!(
        a.rpc(addr, b"status"),
        b.serve_rpc(&listener, |_| async {
            b.revoke();
            std::future::pending().await
        }),
    );
    assert_eq!(server, Err(Error::Revoked));
    assert_eq!(client, Err(Error::Unknown));
    assert_eq!(b.pair_rpc(a.anchor()), Err(Error::Revoked));
    assert_eq!(b.rpc(addr, b"status").await, Err(Error::Revoked));
    assert_eq!(b.serve_rpc(&listener, forbidden).await, Err(Error::Revoked));
    Ok(())
}
