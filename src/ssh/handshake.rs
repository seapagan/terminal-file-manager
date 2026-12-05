//! Bound the socket lifetime until russh hands back the client session.
use super::{PinnedHost, Session, channels::SessionChannel};
use russh::{ChannelWriteHalf, client};
use std::{net, sync::Arc};
use tokio::{
    io::{self, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
    task::JoinHandle,
};

pub(super) async fn forward(
    config: client::Config,
    (host, port): (&str, u16),
    handler: PinnedHost,
    parent: &Session,
) -> Result<client::Handle<PinnedHost>, russh::Error> {
    let stream = {
        let mut owner = parent.forward.lock().await;
        close_forward(&mut owner).await?;
        let channel = parent
            .handle
            .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
            .await?;
        let (forward, stream) = Forward::new(channel);
        *owner = Some(forward);
        stream
    };
    client::connect_stream(Arc::new(config), stream, handler).await
}

pub(super) struct Forward {
    stop_reading: Option<oneshot::Sender<()>>,
    pump: Option<JoinHandle<()>>,
    writer: Arc<ChannelWriteHalf<client::Msg>>,
}

impl Forward {
    fn new(channel: SessionChannel) -> (Self, impl io::AsyncRead + io::AsyncWrite + Unpin) {
        let (mut reader, writer) = channel.split();
        let writer = Arc::new(writer);
        let sending = writer.clone();
        // Separate pipes let each direction signal EOF independently on drop.
        let (incoming, mut receive) = io::duplex(64 * 1024);
        let (mut send, outgoing) = io::duplex(64 * 1024);
        let (stop_reading, stop) = oneshot::channel();
        let pump = tokio::spawn(async move {
            let read = async move {
                let mut stream = reader.make_reader();
                tokio::select! {
                    _ = stop => {}
                    _ = io::copy(&mut stream, &mut receive) => {}
                }
            };
            let write = async {
                let mut stream = sending.make_writer();
                let _ = io::copy(&mut send, &mut stream).await;
                let _ = stream.shutdown().await;
            };
            tokio::join!(read, write);
        });
        (
            Self {
                stop_reading: Some(stop_reading),
                pump: Some(pump),
                writer,
            },
            io::join(incoming, outgoing),
        )
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        if let Some(pump) = &self.pump {
            pump.abort();
        }
    }
}

pub(super) async fn close_forward(owner: &mut Option<Forward>) -> Result<(), russh::Error> {
    if let Some(forward) = owner {
        // Unblock the child and flush its already-queued DISCONNECT before submitting CLOSE.
        drop(forward.stop_reading.take());
        if let Some(pump) = &mut forward.pump {
            let _ = pump.await;
            forward.pump = None;
        }
        forward.writer.close().await?;
        *owner = None;
    }
    Ok(())
}

pub(super) async fn connect(
    config: client::Config,
    endpoint: (&str, u16),
    handler: PinnedHost,
) -> Result<client::Handle<PinnedHost>, russh::Error> {
    let socket = TcpStream::connect(endpoint).await?.into_std()?;
    let mut pending = HandshakeSocket(Some(socket.try_clone()?));
    let handle =
        client::connect_stream(Arc::new(config), TcpStream::from_std(socket)?, handler).await?;
    pending.0.take();
    Ok(handle)
}

struct HandshakeSocket(Option<net::TcpStream>);

impl Drop for HandshakeSocket {
    fn drop(&mut self) {
        // Russh owns the original socket in a spawned task during key exchange.
        if let Some(socket) = self.0.take() {
            let _ = socket.shutdown(net::Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{
        Channel, ChannelId, Preferred,
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server,
    };
    use std::time::Duration;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        sync::oneshot,
        time::timeout,
    };

    #[tokio::test]
    async fn cancelling_key_exchange_closes_a_silent_peers_socket() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x2a; 32]));
        let client = tokio::spawn(async move {
            connect(
                client::Config::default(),
                ("127.0.0.1", port),
                PinnedHost::Pinned(key.public_key().clone()),
            )
            .await
        });
        timeout(Duration::from_secs(5), async {
            let (peer, _) = listener.accept().await.unwrap();
            let mut peer = BufReader::new(peer);
            peer.read_until(b'\n', &mut Vec::new()).await.unwrap();
            peer.write_all(b"SSH-2.0-stalled-fixture\r\n")
                .await
                .unwrap();
            // Wait for russh's separate key-exchange task to write its first packet.
            assert_ne!(peer.read_u32().await.unwrap(), 0);
            client.abort();
            assert!(client.await.err().unwrap().is_cancelled());
            peer.read_to_end(&mut Vec::new()).await.unwrap();
        })
        .await
        .expect("cancelling SSH key exchange must close the transport");
    }

    #[tokio::test]
    async fn retiring_parent_closes_forward_before_disconnect_with_live_child() {
        timeout(Duration::from_secs(5), verify_close_order())
            .await
            .expect("forwarding teardown stalled");
    }

    async fn verify_close_order() {
        let jump = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let jump_port = jump.local_addr().unwrap().port();
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x3a; 32]));
        let trusted = key.public_key().clone();
        let (closed, closure) = oneshot::channel();
        let peer = serve(jump, key.clone(), Gateway(Some(closed)));
        let destination = serve(target, key, Gateway(None));
        let parent = Session::connect(
            "127.0.0.1",
            jump_port,
            "fixture",
            trusted.clone(),
            super::super::Credentials::Password("fixture"),
        )
        .await
        .unwrap();

        let child = Session::negotiate(
            "127.0.0.1",
            target_port,
            PinnedHost::Pinned(trusted),
            &Preferred::DEFAULT,
            Some(&parent),
        )
        .await
        .unwrap();
        // Retain the child handle to keep cleanup independent of its stream destructor.
        parent.disconnect().await.unwrap();
        // The jump stops parsing channel messages once it receives SSH DISCONNECT.
        peer.await.unwrap().unwrap();
        closure
            .await
            .expect("missing CHANNEL_CLOSE before SSH DISCONNECT");
        drop(child);
        assert!(matches!(
            destination.await.unwrap(),
            Err(russh::Error::IO(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof
        ));
    }

    fn serve(
        listener: TcpListener,
        key: PrivateKey,
        handler: Gateway,
    ) -> JoinHandle<Result<(), russh::Error>> {
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let config = Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            });
            server::run_stream(config, socket, handler).await?.await
        })
    }

    struct Gateway(Option<oneshot::Sender<()>>);

    impl server::Handler for Gateway {
        type Error = russh::Error;

        async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: Channel<server::Msg>,
            host: &str,
            port: u32,
            _: &str,
            _: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            assert_eq!(host, "127.0.0.1");
            let mut target = TcpStream::connect((host, u16::try_from(port).unwrap())).await?;
            reply.accept().await;
            tokio::spawn(async move {
                let _ = io::copy_bidirectional(&mut channel.into_stream(), &mut target).await;
            });
            Ok(())
        }

        async fn channel_close(
            &mut self,
            _: ChannelId,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            self.0.take().unwrap().send(()).unwrap();
            Ok(())
        }
    }
}
