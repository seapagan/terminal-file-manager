use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use russh::keys::{
    Algorithm, HashAlg,
    ssh_key::rand_core::{TryCryptoRng, TryRng},
};
use std::{convert::Infallible, path::Path};
use tokio::sync::mpsc;

struct FixtureRandom(SystemRandom);

impl TryRng for FixtureRandom {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.0.fill(bytes).unwrap();
        Ok(())
    }
}

impl TryCryptoRng for FixtureRandom {}

#[derive(Debug, PartialEq, Eq)]
enum Signature {
    Offered(Algorithm),
    Verified(Algorithm),
}

struct PeerKey {
    key: PublicKey,
    observed: mpsc::UnboundedSender<Signature>,
}

impl server::Handler for PeerKey {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        assert_eq!(user, USER);
        assert_eq!(offer.public_key, &self.key);
        self.observed
            .send(Signature::Offered(offer.algorithm.clone()))
            .unwrap();
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        assert_eq!(user, USER);
        assert_eq!(key.public_key, &self.key);
        self.observed
            .send(Signature::Verified(key.algorithm.clone()))
            .unwrap();
        Ok(Auth::Accept)
    }
}

async fn connect_to_rsa_server(
    path: &Path,
    client: &PublicKey,
    offered: Option<HashAlg>,
) -> (
    std::io::Result<Session>,
    mpsc::UnboundedReceiver<Signature>,
    JoinHandle<Result<(), russh::Error>>,
) {
    let host = fixture_key(1);
    let trusted = host.public_key().clone();
    let config = Arc::new(server::Config {
        keys: vec![host],
        preferred: russh::Preferred {
            key: vec![Algorithm::Ed25519, Algorithm::Rsa { hash: offered }].into(),
            ..russh::Preferred::DEFAULT
        },
        ..Default::default()
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (observed, events) = mpsc::unbounded_channel();
    let peer = PeerKey {
        key: client.clone(),
        observed,
    };
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        server::run_stream(config, socket, peer).await?.await
    });
    let attempt = Session::connect(
        "127.0.0.1",
        port,
        USER,
        trusted,
        Credentials::PrivateKey {
            path,
            passphrase: None,
        },
    )
    .await;
    (attempt, events, server)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rsa_signs_with_the_server_sha2_algorithm_and_never_offers_sha1() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rsa-fixture");
    let key = PrivateKey::random(
        &mut FixtureRandom(SystemRandom::new()),
        Algorithm::Rsa { hash: None },
    )
    .unwrap();
    key.write_openssh_file(&path, LineEnding::LF).unwrap();
    for hash in [HashAlg::Sha256, HashAlg::Sha512] {
        let (login, mut events, server) =
            connect_to_rsa_server(&path, key.public_key(), Some(hash)).await;
        let algorithm = Algorithm::Rsa { hash: Some(hash) };
        assert_eq!(
            events.try_recv().unwrap(),
            Signature::Offered(algorithm.clone())
        );
        assert_eq!(events.try_recv().unwrap(), Signature::Verified(algorithm));
        assert!(events.try_recv().is_err());
        login.unwrap().disconnect().await.unwrap();
        timeout(LIMIT, server).await.unwrap().unwrap().unwrap();
    }
    let (login, mut events, server) = connect_to_rsa_server(&path, key.public_key(), None).await;
    assert!(
        login
            .err()
            .unwrap()
            .to_string()
            .contains("no permitted RSA/SHA-2")
    );
    let _ = timeout(LIMIT, server).await.unwrap().unwrap();
    assert_eq!(
        events.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    );
    rsa_host_size_is_checked_before_trust(key).await;
}

async fn rsa_host_size_is_checked_before_trust(host: PrivateKey) {
    let config = Arc::new(server::Config {
        keys: vec![host],
        ..Default::default()
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (observed, mut offers) = mpsc::unbounded_channel();
    let peer = PeerKey {
        key: fixture_key(2).public_key().clone(),
        observed,
    };
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        server::run_stream(config, socket, peer).await?.await
    });
    crate::sftp::browser::hosts::denied_key_policy(
        port,
        "RequiredRSASize 8192",
        "",
        "SSH host key does not satisfy",
        None,
    );
    assert!(timeout(LIMIT, server).await.unwrap().unwrap().is_err());
    assert!(offers.try_recv().is_err());
}
