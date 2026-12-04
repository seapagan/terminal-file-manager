//! Bound the socket lifetime until russh hands back the client session.
use super::PinnedHost;
use russh::client;
use std::{net, sync::Arc};
use tokio::net::TcpStream;

pub(super) async fn forward(
    config: client::Config,
    (host, port): (&str, u16),
    handler: PinnedHost,
    parent: &client::Handle<PinnedHost>,
) -> Result<client::Handle<PinnedHost>, russh::Error> {
    let channel = parent
        .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
        .await?;
    client::connect_stream(Arc::new(config), channel.into_stream(), handler).await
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
    use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
    use std::time::Duration;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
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
}
