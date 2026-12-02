use super::*;
use russh::{
    ChannelId,
    keys::{PrivateKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair},
    server,
};
use std::sync::Arc;
use tokio::sync::mpsc;

struct Client(russh::keys::PublicKey, mpsc::UnboundedSender<ChannelId>);

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(matches!(key, PublicKeyOrCertificate::PublicKey { key, .. } if key == &self.0))
    }

    fn adjust_window(&mut self, channel: ChannelId, window: u32) -> u32 {
        self.1.send(channel).unwrap();
        window
    }
}

struct Server {
    opened: mpsc::UnboundedSender<ChannelId>,
    closed: mpsc::UnboundedSender<ChannelId>,
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!((user, password), ("fixture", "fixture"));
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        self.opened.send(channel.id()).unwrap();
        Ok(())
    }

    async fn channel_close(
        &mut self,
        id: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.closed.send(id).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn closes_a_backpressured_channel_without_losing_the_shared_transport() {
    timeout(CONNECT_TIMEOUT, async {
        let (opened, mut open) = mpsc::unbounded_channel();
        let (closed, mut close) = mpsc::unbounded_channel();
        let (adjusted, mut adjust) = mpsc::unbounded_channel();
        let (ssh, peer) = connect(Server { opened, closed }, adjusted).await;
        let channel = ssh.channel_open_session().await.unwrap();
        let peer_channel = open.recv().await.unwrap();

        // The second packet cannot enter the unread, one-slot channel queue.
        for _ in 0..2 {
            peer.handle()
                .data(peer_channel, &b"12345"[..])
                .await
                .unwrap();
            assert_eq!(adjust.recv().await, Some(channel.id()));
        }
        // The client actor is blocked and cannot drain its ten-slot send queue.
        for _ in 0..10 {
            ssh.send_keepalive(true).await.unwrap();
        }

        close_channel(channel).await.unwrap();
        assert_eq!(close.recv().await, Some(peer_channel));
        ssh.send_ping().await.unwrap();
        let other = ssh.channel_open_session().await.unwrap();
        let other_peer = open.recv().await.unwrap();
        close_channel(other).await.unwrap();
        assert_eq!(close.recv().await, Some(other_peer));
        ssh.send_ping().await.unwrap();
        ssh.disconnect(russh::Disconnect::ByApplication, "Fixture complete", "")
            .await
            .unwrap();
        assert!(matches!(ssh.await, Ok(()) | Err(russh::Error::Disconnect)));
        peer.await.unwrap();
    })
    .await
    .expect("SSH close fixture stalled");
}

async fn connect(
    handler: Server,
    adjusted: mpsc::UnboundedSender<ChannelId>,
) -> (client::Handle<Client>, server::RunningSession<Server>) {
    let (client_stream, server_stream) = duplex(SFTP_STREAM_BUFFER);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[2; 32]));
    let client = Client(key.public_key().clone(), adjusted);
    let server_config = Arc::new(server::Config {
        keys: vec![key],
        ..Default::default()
    });
    let server = tokio::spawn(server::run_stream(server_config, server_stream, handler));
    let config = client::Config {
        window_size: 8,
        channel_buffer_size: 1,
        ..Default::default()
    };
    let mut ssh = client::connect_stream(Arc::new(config), client_stream, client)
        .await
        .unwrap();
    assert!(
        ssh.authenticate_password("fixture", "fixture")
            .await
            .unwrap()
            .success()
    );
    (ssh, server.await.unwrap().unwrap())
}
