use std::time::Duration;

use nyoru_mesh::{Error, Listener, Node, Result, Scope, Update};
use tokio::time::timeout;

async fn listener() -> Listener {
    Listener::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap()
}

fn pair() -> (Node, Node) {
    let a = Node::new("lab").unwrap();
    let b = Node::new("lab").unwrap();
    let scopes = [
        Scope::host("h").with_credential("selected"),
        Scope::host("metadata"),
    ];
    a.pair(b.anchor(), scopes.clone()).unwrap();
    b.pair(a.anchor(), scopes).unwrap();
    (a, b)
}

async fn exchange(sender: &Node, receiver: &Node, update: &Update) -> (Result<()>, Result<Update>) {
    let socket = listener().await;
    let addr = socket.local_addr().unwrap();
    timeout(Duration::from_secs(5), async {
        tokio::join!(sender.send(addr, update), receiver.receive(&socket))
    })
    .await
    .expect("exchange timed out")
}

#[tokio::test]
async fn two_way_host_snapshots_and_only_the_selected_credential() {
    let (a, b) = pair();
    let selected = vec![0, 0xff, 0, 0x80];
    let host = Update::host("h", 1, vec![0, 0xff, 1]);
    let (sent, received) = exchange(&a, &b, &host).await;
    sent.unwrap();
    let received = received.unwrap();
    assert_eq!(received.host_id, "h");
    assert_eq!(received.version, 1);
    assert_eq!(received.metadata, host.metadata);
    assert!(received.credential.is_none());

    let snapshot = Update::host("h", 2, b"test.invalid".to_vec())
        .with_credential("selected", selected.clone());
    let (sent, received) = exchange(&a, &b, &snapshot).await;
    sent.unwrap();
    let credential = received.unwrap().credential.unwrap();
    assert_eq!(credential.id, "selected");
    assert!(credential.bytes.as_slice() == selected);

    let (sent, received) = exchange(&b, &a, &host).await;
    sent.unwrap();
    assert!(received.unwrap().credential.is_none());
    let other = Update::host("metadata", 1, vec![1]);
    let (sent, received) = exchange(&a, &b, &other).await;
    sent.unwrap();
    assert_eq!(received.unwrap().host_id, "metadata");
}

#[tokio::test]
async fn outgoing_scope_and_size_checks_run_before_connecting() {
    let (a, _) = pair();
    let addr = "127.0.0.1:0".parse().unwrap();
    for update in [
        Update::host("unselected", 1, vec![1]),
        Update::host("h", 1, vec![1]).with_credential("control", vec![2]),
        Update::host("metadata", 1, vec![1]).with_credential("selected", vec![3]),
    ] {
        assert_eq!(a.send(addr, &update).await, Err(Error::Denied));
    }
    for update in [
        Update::host("h", 0, vec![1]),
        Update::host("h", 1, vec![]),
        Update::host("h", 1, vec![1; 256 * 1024 + 1]),
        Update::host("h", 1, vec![1]).with_credential("selected", vec![]),
        Update::host("h", 1, vec![1]).with_credential("selected", vec![0; 65537]),
    ] {
        assert_eq!(a.send(addr, &update).await, Err(Error::Invalid));
    }
}

#[tokio::test]
async fn receiver_checks_workspace_host_and_credential_before_acceptance() {
    for (workspace, scope) in [
        ("other", Scope::host("h").with_credential("selected")),
        ("lab", Scope::host("another")),
        ("lab", Scope::host("h")),
    ] {
        let a = Node::new("lab").unwrap();
        let b = Node::new(workspace).unwrap();
        a.pair(b.anchor(), [Scope::host("h").with_credential("selected")])
            .unwrap();
        b.pair(a.anchor(), [scope]).unwrap();
        let update = Update::host("h", 1, vec![1]).with_credential("selected", vec![2]);
        let (sent, received) = exchange(&a, &b, &update).await;
        assert_eq!(sent, Err(Error::Denied));
        assert!(matches!(received, Err(Error::Denied)));
    }
}

#[tokio::test]
async fn unpaired_endpoint_cannot_receive_and_untrusted_sender_cannot_write() {
    let (a, b) = pair();
    let outsider = Node::new("lab").unwrap();
    let socket = listener().await;
    assert!(matches!(
        outsider.receive(&socket).await,
        Err(Error::Unpaired)
    ));
    outsider
        .pair(a.anchor(), [Scope::host("h").with_credential("selected")])
        .unwrap();
    let update = Update::host("h", 1, vec![1]).with_credential("selected", vec![2]);
    let (sent, received) = exchange(&a, &outsider, &update).await;
    assert_eq!(sent, Err(Error::Authentication));
    assert!(received.is_err());
    let (sent, received) = exchange(&outsider, &a, &update).await;
    assert!(sent.is_err());
    assert!(matches!(received, Err(Error::Authentication)));
    let (sent, received) = exchange(&b, &a, &update).await;
    sent.unwrap();
    assert!(received.unwrap().credential.is_some());
}

#[tokio::test]
async fn concurrent_duplicates_are_delivered_once_and_older_versions_stay_rejected() {
    let (a, b) = pair();
    let update = Update::host("h", 10, vec![1; 65536]);
    let (first, second) = tokio::join!(exchange(&a, &b, &update), exchange(&a, &b, &update));
    let (ok, rejected) = if first.0.is_ok() {
        (first, second)
    } else {
        (second, first)
    };
    ok.0.unwrap();
    assert_eq!(ok.1.unwrap().version, 10);
    assert_eq!(rejected.0, Err(Error::Replay));
    assert!(matches!(rejected.1, Err(Error::Replay)));
    for version in [9, 10] {
        let update = Update::host("h", version, vec![2]);
        let (sent, received) = exchange(&a, &b, &update).await;
        assert_eq!(sent, Err(Error::Replay));
        assert!(matches!(received, Err(Error::Replay)));
    }
}

#[tokio::test]
async fn revocation_wakes_idle_listener_and_cannot_be_undone_by_pairing_again() {
    let (a, b) = pair();
    let socket = listener().await;
    let addr = socket.local_addr().unwrap();
    let mut pending = Box::pin(a.receive(&socket));
    tokio::select! {
        biased;
        _ = &mut pending => panic!("expected a pending receive"),
        _ = tokio::task::yield_now() => {},
    }
    a.revoke();
    assert!(matches!(
        timeout(Duration::from_secs(1), pending).await,
        Ok(Err(Error::Revoked))
    ));
    assert_eq!(a.pair(b.anchor(), [Scope::host("h")]), Err(Error::Revoked));
    assert_eq!(
        a.send(addr, &Update::host("h", 1, vec![1])).await,
        Err(Error::Revoked)
    );
    assert!(matches!(a.receive(&socket).await, Err(Error::Revoked)));
}

#[test]
fn pairing_requires_an_explicit_distinct_anchor_and_unambiguous_scopes() {
    let a = Node::new("lab").unwrap();
    let b = Node::new("lab").unwrap();
    assert_eq!(a.pair(a.anchor(), [Scope::host("h")]), Err(Error::Identity));
    assert_eq!(a.pair(&[1, 2], [Scope::host("h")]), Err(Error::Identity));
    assert_eq!(a.pair(b.anchor(), []), Err(Error::Invalid));
    assert_eq!(
        a.pair(b.anchor(), [Scope::host("h"), Scope::host("h")]),
        Err(Error::Invalid)
    );
    a.pair(b.anchor(), [Scope::host("h")]).unwrap();
    assert_eq!(
        a.pair(b.anchor(), [Scope::host("other")]),
        Err(Error::AlreadyPaired)
    );
}
