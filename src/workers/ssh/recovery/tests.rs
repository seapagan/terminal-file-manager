use super::*;
use crate::{
    fs::IgnoreContext,
    ssh::{Credentials, Session},
};
use russh::{
    Disconnect,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

struct Peer;

impl server::Handler for Peer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!((user, password), ("fixture", "fixture"));
        Ok(server::Auth::Accept)
    }
}

struct TestPeer {
    handle: server::Handle,
    task: JoinHandle<Result<(), russh::Error>>,
}

async fn connect() -> (Session, TestPeer) {
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[19; 32]));
    let pubkey = key.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (started, ready) = oneshot::channel();
    let task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let peer = server::run_stream(config, socket, Peer).await.unwrap();
        assert!(started.send(peer.handle()).is_ok());
        peer.await
    });
    let session = Session::connect(
        "127.0.0.1",
        port,
        "fixture",
        pubkey,
        Credentials::Password("fixture"),
    )
    .await
    .unwrap();
    (
        session,
        TestPeer {
            handle: ready.await.unwrap(),
            task,
        },
    )
}

#[test]
fn cancellation_does_not_discard_a_completed_recovery_for_shared_panes() {
    for publish_first in [true, false] {
        check_cancellation_order(publish_first);
    }
}

fn check_cancellation_order(publish_first: bool) {
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    let runtime = pool.runtime.as_ref().unwrap();
    let ((old, old_peer), (next, next_peer)) =
        runtime.block_on(async { tokio::join!(connect(), connect()) });
    let old = Connection::owned(old, pool.retirement(), None);
    let next = Connection::owned(next, pool.retirement(), None);
    runtime.block_on(disconnect_peer(&old, old_peer));
    let recovered = next.clone();
    let attempt = runtime.spawn(async move { Ok(recovered) });
    runtime.block_on(timeout_finished(&attempt));
    for pane in 0..2 {
        pool.install_connection(pane, old.clone());
    }
    pool.ssh_recoveries.push(Lost {
        connection: Arc::downgrade(&old),
        attempt: Some(attempt),
    });
    drop(old);

    if !publish_first {
        assert!(
            pool.cancel_recovery(0).is_empty(),
            "a completed recovery cannot be cancelled"
        );
    }
    let events = pool.collect_recovery();
    assert!(matches!(events.as_slice(), [RecoveryEvent::Restored(panes)] if panes == &[0, 1]));
    assert!(
        pool.cancel_recovery(1).is_empty(),
        "the replacement connection cannot be cancelled"
    );
    assert_eq!(pool.owners(&next), [0, 1]);
    drop(next);
    pool.shutdown_ssh().unwrap();
    pool.runtime
        .as_ref()
        .unwrap()
        .block_on(next_peer.task)
        .unwrap()
        .unwrap();
}

async fn disconnect_peer(old: &Session, peer: TestPeer) {
    peer.handle
        .disconnect(
            Disconnect::ByApplication,
            "fixture loss".into(),
            String::new(),
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while !old.is_closed() {
            tokio::task::yield_now().await;
        }
        peer.task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

async fn timeout_finished(attempt: &Attempt) {
    timeout(Duration::from_secs(5), async {
        while !attempt.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
