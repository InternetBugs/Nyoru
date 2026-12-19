use super::*;

async fn setup() -> Result<(Node, Node, Listener)> {
    let a = Node::new("lab")?;
    let b = Node::new("lab")?;
    a.pair_rpc(b.anchor())?;
    b.pair_rpc(a.anchor())?;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    Ok((a, b, listener))
}

#[tokio::test]
async fn failed_dispatch_consumes_sequence_and_old_offers_never_reach_handler() -> Result<()> {
    let (a, b, listener) = setup().await?;
    let addr = listener.local_addr()?;
    let (client, server) = tokio::join!(
        a.rpc(addr, b"request"),
        b.serve_rpc(&listener, |_| async { Err(Error::Denied) }),
    );
    assert_eq!(client, Err(Error::Unknown));
    assert_eq!(server, Err(Error::Denied));
    for (seq, len, reason) in [
        (1, 7, Error::Replay),
        (0, 7, Error::Replay),
        (2, MAX_RPC_REQUEST + 1, Error::Protocol),
    ] {
        let retry = async {
            let mut socket = a.rpc_peer()?.tls.connect(addr).await?;
            offer(&mut socket, "lab", seq, len).await
        };
        let (client, server) = tokio::join!(
            retry,
            b.serve_rpc(&listener, |_| async {
                panic!("disallowed offer dispatched")
            }),
        );
        assert!(client.is_err());
        assert_eq!(server, Err(reason));
    }
    let (client, server) = tokio::join!(
        a.rpc(addr, b"status"),
        b.serve_rpc(&listener, |_| async { Ok(b"ok".to_vec()) }),
    );
    server?;
    assert_eq!(client?, b"ok");
    Ok(())
}
