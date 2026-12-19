//! Bound the socket lifetime until russh hands back the client session.
use super::{
    PinnedHost, Session,
    channels::{Priority, SessionChannel},
};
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
    let (stream, ready) = {
        let mut owner = parent.forward.lock().await;
        close_forward(&mut owner).await?;
        let handle = parent.handle.clone();
        let host = host.to_owned();
        let (channel, _) = parent
            .opens
            .open_with(Priority::Foreground, None, move || async move {
                handle
                    .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                    .await
            })
            .await?;
        let (ready, pending) = oneshot::channel();
        let (forward, stream) = Forward::new(channel, pending);
        *owner = Some(forward);
        (stream, ready)
    };
    let handle = client::connect_stream(Arc::new(config), stream, handler).await?;
    let _ = ready.send(());
    Ok(handle)
}

pub(super) struct Forward {
    stop_reading: Option<oneshot::Sender<()>>,
    pump: Option<JoinHandle<Result<bool, russh::Error>>>,
    writer: Arc<ChannelWriteHalf<client::Msg>>,
}

impl Forward {
    fn new(
        channel: SessionChannel,
        pending: oneshot::Receiver<()>,
    ) -> (Self, impl io::AsyncRead + io::AsyncWrite + Unpin) {
        let (reader, writer) = channel.split();
        let writer = Arc::new(writer);
        let sending = writer.clone();
        // Separate pipes let each direction signal EOF independently on drop.
        let (incoming, receive) = io::duplex(64 * 1024);
        let (send, outgoing) = io::duplex(64 * 1024);
        let (stop_reading, stop) = oneshot::channel();
        let pump = tokio::spawn(async move {
            let abandoned = tokio::select! {
                biased;
                Err(_) = pending => true,
                () = pump_streams(reader, &sending, receive, send, stop) => false,
            };
            if abandoned {
                // The unclaimed russh task may still own the child stream.
                // Drop both bridge halves before closing the forwarding channel.
                sending.close().await?;
            }
            Ok(abandoned)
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

async fn pump_streams(
    mut reader: russh::ChannelReadHalf,
    writer: &ChannelWriteHalf<client::Msg>,
    mut receive: io::DuplexStream,
    mut send: io::DuplexStream,
    stop: oneshot::Receiver<()>,
) {
    let read = async move {
        let mut stream = reader.make_reader();
        tokio::select! {
            _ = stop => {}
            _ = io::copy(&mut stream, &mut receive) => {}
        }
    };
    let write = async {
        let mut stream = writer.make_writer();
        let _ = io::copy(&mut send, &mut stream).await;
        let _ = stream.shutdown().await;
    };
    tokio::join!(read, write);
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
        let closed = if let Some(pump) = &mut forward.pump {
            pump.await
                .unwrap_or_else(|error| Err(io::Error::other(error).into()))
        } else {
            Ok(false)
        };
        forward.pump = None;
        if !closed? {
            forward.writer.close().await?;
        }
        *owner = None;
    }
    Ok(())
}

pub(super) async fn stop_forward(owner: &mut Option<Forward>) {
    if let Some(mut forward) = owner.take()
        && let Some(pump) = forward.pump.take()
    {
        pump.abort();
        let _ = pump.await;
    }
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
                PinnedHost::pinned(key.public_key().clone()),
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

    #[tokio::test]
    async fn cancelling_a_direct_open_closes_the_late_confirmation() {
        let (started, request) = oneshot::channel();
        let (release, delayed) = oneshot::channel();
        let (closed, closure) = oneshot::channel();
        let (parent, peer) = parent(Gateway {
            closed: Some(closed),
            gate: Some((started, delayed)),
        })
        .await;
        {
            let handshake = negotiate_child(&parent, 22);
            tokio::pin!(handshake);
            tokio::select! {
                result = request => result.unwrap(),
                _ = &mut handshake => panic!("the forwarding open is still unconfirmed"),
            }
        }
        release.send(()).unwrap();
        timeout(Duration::from_secs(2), closure)
            .await
            .expect("the abandoned forwarding channel must close on confirmation")
            .unwrap();
        parent.disconnect().await.unwrap();
        peer.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn cancelling_forwarded_key_exchange_releases_the_silent_destination() {
        timeout(Duration::from_secs(5), verify_cancelled_exchange())
            .await
            .expect("cancelled jump handshake stalled route retirement");
    }

    async fn verify_cancelled_exchange() {
        let (closed, closure) = oneshot::channel();
        let (parent, peer) = parent(Gateway::closing(closed)).await;
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = target.local_addr().unwrap().port();
        let (started, key_exchange) = oneshot::channel();
        let silent = tokio::spawn(hold_key_exchange(target, started));
        {
            let handshake = negotiate_child(&parent, port);
            tokio::pin!(handshake);
            tokio::select! {
                result = key_exchange => result.unwrap(),
                _ = &mut handshake => panic!("the silent peer has not completed key exchange"),
            }
        }
        timeout(Duration::from_secs(2), closure)
            .await
            .expect("cancelling key exchange must release the forwarding channel")
            .unwrap();
        parent.disconnect().await.unwrap();
        peer.await.unwrap().unwrap();
        silent.await.unwrap();
    }

    #[tokio::test]
    async fn forwarded_symlink_order_uses_the_authenticated_destination_identification() {
        timeout(Duration::from_secs(5), verify_forwarded_symlink_order())
            .await
            .expect("forwarded SSH authentication stalled");
    }

    async fn verify_forwarded_symlink_order() {
        use crate::ssh::SymlinkOrder;
        use std::collections::HashMap;

        let (parent, peer) = parent(Gateway::default()).await;
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = target.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x3a; 32]));
        let destination = serve_with_id(
            target,
            key,
            Gateway::default(),
            Some("SSH-2.0-AsyncSSH_2.24.2"),
        );
        let mut child = negotiate_child(&parent, port).await.unwrap();
        let extensions = HashMap::new();

        assert_eq!(
            parent.symlink_order(&extensions).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            child.symlink_order(&extensions).unwrap_err().kind(),
            io::ErrorKind::NotConnected
        );
        child
            .login("fixture", crate::ssh::Credentials::Password("fixture"))
            .await
            .unwrap();
        assert_eq!(
            child.symlink_order(&extensions).unwrap(),
            SymlinkOrder::LinkFirst
        );

        child.disconnect().await.unwrap();
        destination.await.unwrap().unwrap();
        parent.disconnect().await.unwrap();
        peer.await.unwrap().unwrap();
    }

    async fn hold_key_exchange(listener: TcpListener, started: oneshot::Sender<()>) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut peer = BufReader::new(socket);
        peer.read_until(b'\n', &mut Vec::new()).await.unwrap();
        peer.write_all(b"SSH-2.0-stalled-fixture\r\n")
            .await
            .unwrap();
        assert_ne!(peer.read_u32().await.unwrap(), 0);
        started.send(()).unwrap();
        peer.read_to_end(&mut Vec::new()).await.unwrap();
    }

    async fn parent(handler: Gateway) -> (Session, JoinHandle<Result<(), russh::Error>>) {
        let jump = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = jump.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x3a; 32]));
        let trust = key.public_key().clone();
        let peer = serve(jump, key, handler);
        let session = Session::connect(
            "127.0.0.1",
            port,
            "fixture",
            trust,
            super::super::Credentials::Password("fixture"),
        )
        .await
        .unwrap();
        (session, peer)
    }

    async fn negotiate_child(parent: &Session, port: u16) -> io::Result<Session> {
        Session::negotiate(
            "127.0.0.1",
            port,
            PinnedHost::pinned(parent.host_key().clone()),
            &Preferred::DEFAULT,
            Some(parent),
            Default::default(),
        )
        .await
    }

    async fn verify_close_order() {
        let jump = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let jump_port = jump.local_addr().unwrap().port();
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[0x3a; 32]));
        let trusted = key.public_key().clone();
        let (closed, closure) = oneshot::channel();
        let peer = serve(jump, key.clone(), Gateway::closing(closed));
        let destination = serve(target, key, Gateway::default());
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
            PinnedHost::pinned(trusted),
            &Preferred::DEFAULT,
            Some(&parent),
            Default::default(),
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
        serve_with_id(listener, key, handler, None)
    }

    fn serve_with_id(
        listener: TcpListener,
        key: PrivateKey,
        handler: Gateway,
        id: Option<&'static str>,
    ) -> JoinHandle<Result<(), russh::Error>> {
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut config = server::Config {
                keys: vec![key],
                ..Default::default()
            };
            if let Some(id) = id {
                config.server_id = russh::SshId::Standard(id.into());
            }
            server::run_stream(Arc::new(config), socket, handler)
                .await?
                .await
        })
    }

    #[derive(Default)]
    struct Gateway {
        closed: Option<oneshot::Sender<()>>,
        gate: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    }

    impl Gateway {
        fn closing(closed: oneshot::Sender<()>) -> Self {
            Self {
                closed: Some(closed),
                gate: None,
            }
        }
    }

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
            if let Some((started, release)) = self.gate.take() {
                started.send(()).unwrap();
                tokio::spawn(async move {
                    release.await.unwrap();
                    reply.accept().await;
                });
                return Ok(());
            }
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
            self.closed.take().unwrap().send(()).unwrap();
            Ok(())
        }
    }
}
