use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use russh::{
    keys::{
        PrivateKey, PublicKey,
        ssh_key::{Cipher, Kdf, LineEnding, private::Ed25519Keypair},
    },
    server::{self, Auth, PublicKeyOffer, VerifiedPublicKey},
};
use terminal_file_manager::ssh::{Credentials, Session};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

#[path = "ssh/sftp.rs"]
mod sftp;

const USER: &str = "test-user";
const PASSWORD: &str = "loopback-fixture-password";
const LIMIT: Duration = Duration::from_secs(10);

#[path = "ssh/interactive.rs"]
mod interactive;
#[path = "ssh/rsa.rs"]
mod rsa;

struct Server {
    attempts: Arc<AtomicUsize>,
    client_keys: Vec<PublicKey>,
    sftp: sftp::Subsystem,
    challenge: Option<interactive::Login>,
    forward: Option<u16>,
}

impl server::Handler for Server {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, Self::Error> {
        use russh::MethodKind::{Password, PublicKey};
        const NORMAL: &[russh::MethodKind] = &[PublicKey, Password];
        let methods = self
            .challenge
            .as_ref()
            .map_or(NORMAL, interactive::Login::methods);
        Ok(Auth::Reject {
            proceed_with_methods: Some(methods.into()),
            partial_success: false,
        })
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Ok(
            if user == self.sftp.password_user.unwrap_or(USER) && password == PASSWORD {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        if let Some(offers) = &self.sftp.key_offers {
            offers.send(offer.public_key.clone()).unwrap();
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if user != USER
            || !self
                .client_keys
                .iter()
                .any(|allowed| key.public_key.key_data() == allowed.key_data())
        {
            return Ok(Auth::reject());
        }
        Ok(self
            .challenge
            .as_mut()
            .map_or(Auth::Accept, interactive::Login::accept_key))
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        Ok(match &mut self.challenge {
            Some(login) if user == USER => login.respond(response),
            _ => Auth::reject(),
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.sftp.open(channel, reply, session).await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(target) = self.forward.filter(|target| u32::from(*target) == port) else {
            return Ok(());
        };
        assert_eq!(host, "127.0.0.1");
        let mut socket = tokio::net::TcpStream::connect((host, target)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut socket).await;
        });
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.sftp.exec.request(channel, command, session)
    }

    async fn subsystem_request(
        &mut self,
        channel: russh::ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.sftp.start(channel, name, session).await
    }

    async fn channel_eof(
        &mut self,
        channel: russh::ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.sftp.observe_eof(channel, session)
    }

    async fn channel_close(
        &mut self,
        channel: russh::ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.sftp.channel_closed(channel, session)
    }
}

fn fixture_key(seed: u8) -> PrivateKey {
    PrivateKey::new(Ed25519Keypair::from_seed(&[seed; 32]).into(), "test key").unwrap()
}

struct Peer {
    port: u16,
    host_key: PublicKey,
    attempts: Arc<AtomicUsize>,
    task: JoinHandle<Result<(), russh::Error>>,
}

struct PeerKeys {
    host: u8,
    clients: Vec<u8>,
    forward: Option<u16>,
}

impl PeerKeys {
    fn public_client_keys(&self) -> Vec<PublicKey> {
        self.clients
            .iter()
            .map(|&seed| fixture_key(seed).public_key().clone())
            .collect()
    }
}

impl Peer {
    async fn start() -> Self {
        Self::start_with(sftp::Subsystem::default()).await
    }

    async fn start_with(sftp: sftp::Subsystem) -> Self {
        Self::start_sequence([sftp]).await
    }

    async fn start_sequence<const N: usize>(subsystems: [sftp::Subsystem; N]) -> Self {
        Self::start_with_preferences(subsystems, russh::Preferred::DEFAULT).await
    }

    async fn start_with_preferences<const N: usize>(
        subsystems: [sftp::Subsystem; N],
        preferred: russh::Preferred,
    ) -> Self {
        Self::start_server(subsystems, preferred, None).await
    }

    async fn start_server<const N: usize>(
        subsystems: [sftp::Subsystem; N],
        preferred: russh::Preferred,
        challenge_key_required: Option<bool>,
    ) -> Self {
        Self::start_with_keys(
            subsystems,
            preferred,
            challenge_key_required,
            PeerKeys {
                host: 1,
                clients: vec![2],
                forward: None,
            },
        )
        .await
    }

    async fn start_with_keys<const N: usize>(
        subsystems: [sftp::Subsystem; N],
        preferred: russh::Preferred,
        challenge_key_required: Option<bool>,
        keys: PeerKeys,
    ) -> Self {
        let key = fixture_key(keys.host);
        let client_keys = keys.public_client_keys();
        let host_key = key.public_key().clone();
        let config = Arc::new(server::Config {
            keys: vec![key],
            preferred,
            auth_rejection_time: Duration::ZERO,
            inactivity_timeout: challenge_key_required.is_none().then_some(LIMIT),
            ..Default::default()
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let task = tokio::spawn(async move {
            let mut connections = Vec::with_capacity(N);
            for sftp in subsystems {
                let (socket, _) = listener.accept().await.unwrap();
                let handler = Server {
                    attempts: counter.clone(),
                    client_keys: client_keys.clone(),
                    sftp,
                    challenge: challenge_key_required.map(interactive::Login::new),
                    forward: keys.forward,
                };
                connections.push(server::run_stream(config.clone(), socket, handler).await);
            }
            let mut result = Ok(());
            for connection in connections {
                result = match connection {
                    Ok(session) => session.await,
                    Err(error) => Err(error),
                };
            }
            result
        });
        Self {
            port,
            host_key,
            attempts,
            task,
        }
    }

    async fn connect(&self, credentials: Credentials<'_>) -> std::io::Result<Session> {
        timeout(
            LIMIT,
            Session::connect(
                "127.0.0.1",
                self.port,
                USER,
                self.host_key.clone(),
                credentials,
            ),
        )
        .await
        .expect("client failed to finish authenticating")
    }

    async fn server_finished(self) -> Result<(), russh::Error> {
        timeout(LIMIT, self.task)
            .await
            .expect("connection stayed open")
            .unwrap()
    }
}

#[tokio::test]
async fn password_authenticates_and_disconnects() {
    let peer = Peer::start().await;
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 1);
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn rejects_incorrect_credentials() {
    let peer = Peer::start().await;
    let error = peer
        .connect(Credentials::Password("wrong"))
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("rejected"));
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 1);
    let _ = peer.server_finished().await;
}

#[tokio::test]
async fn mismatched_host_key_blocks_authentication() {
    let mut peer = Peer::start().await;
    peer.host_key = fixture_key(3).public_key().clone();
    let error = peer
        .connect(Credentials::Password(PASSWORD))
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("host key mismatch"));
    assert_eq!(peer.attempts.load(Ordering::Relaxed), 0);
    let _ = peer.server_finished().await;
}

#[tokio::test]
async fn authenticates_with_private_key_file() {
    authenticate_key(fixture_key(2), None).await;
}

#[tokio::test]
async fn authenticates_with_encrypted_private_key_file() {
    let passphrase = "fixture-key-passphrase";
    authenticate_key(encrypted_fixture_key(passphrase), Some(passphrase)).await;
}

fn encrypted_fixture_key(passphrase: &str) -> PrivateKey {
    fixture_key(2)
        .encrypt_with(
            Cipher::Aes256Ctr,
            Kdf::Bcrypt {
                salt: vec![1; 16],
                rounds: 1,
            },
            2,
            passphrase,
        )
        .unwrap()
}

async fn authenticate_key(key: PrivateKey, passphrase: Option<&str>) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("identity");
    key.write_openssh_file(&path, LineEnding::LF).unwrap();
    let peer = Peer::start().await;
    let session = peer
        .connect(Credentials::PrivateKey {
            path: &path,
            passphrase,
        })
        .await
        .unwrap();
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod agent {
    use std::{
        env, io,
        path::Path,
        process::{Child, Command, Stdio},
    };

    use russh::keys::agent::client::AgentClient;
    use tokio::time::sleep;

    use super::{Credentials, Duration, LIMIT, Peer, fixture_key, timeout};

    pub(super) const OWNED_SOCKET: &str = "TFM_TEST_OWNED_AGENT_SOCKET";

    struct OwnedAgent(Child);

    impl Drop for OwnedAgent {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn agent_authenticates_and_disconnects() {
        // Keep the path within the Unix socket length limit on both hosts.
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let socket = root.path().join("agent.sock");
        let _agent = OwnedAgent(
            Command::new("ssh-agent")
                .args(["-D", "-a"])
                .arg(&socket)
                .current_dir(root.path())
                .env("HOME", root.path())
                .env_remove("SSH_AUTH_SOCK")
                .env_remove("SSH_AGENT_PID")
                .env("SSH_ASKPASS", "/usr/bin/false")
                .env("SSH_ASKPASS_REQUIRE", "force")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .expect("the SSH agent regression requires OpenSSH ssh-agent on PATH"),
        );

        // Relaunch this test binary with the fixture's private agent socket.
        // nosemgrep: rust.lang.security.current-exe.current-exe
        let output = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "agent::agent_child"])
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("SSH_AUTH_SOCK", &socket)
            .env(OWNED_SOCKET, &socket)
            .env_remove("SSH_AGENT_PID")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "Owned child entry point; exercised by agent_authenticates_and_disconnects"]
    async fn agent_child() {
        let socket = env::var_os(OWNED_SOCKET).expect("run the SSH agent regression parent");
        assert_eq!(env::var_os("SSH_AUTH_SOCK").as_ref(), Some(&socket));
        let mut agent = timeout(LIMIT, open_fixture_agent(Path::new(&socket)))
            .await
            .expect("fixture agent did not become ready")
            .unwrap();

        assert_agent_error("no plain public keys").await;
        agent.add_identity(&fixture_key(3), &[]).await.unwrap();
        assert_agent_error("rejected").await;
        agent.add_identity(&fixture_key(2), &[]).await.unwrap();
        continues_after_a_refused_agent_signature(&mut agent).await;
        super::sftp::browser::interactive::explicit_agent_does_not_offer_a_disk_identity().await;
        super::sftp::browser::hosts::restricted_agent_uses_only_the_configured_public_key().await;
        super::sftp::browser::pooling::shares_an_agent_login().await;
        super::sftp::browser::interactive::agent_completes_mfa().await;
        super::sftp::browser::interactive::automatic_prefers_agent_over_encrypted_key().await;
        super::sftp::browser::recovery::agent_reauthenticates_after_transport_loss(&mut agent)
            .await;
        super::sftp::browser::jumps::credentials::agent_recovery_does_not_fall_back_to_a_private_key(
            &mut agent,
        ).await;
        let peer = Peer::start().await;
        let session = peer.connect(Credentials::Agent).await.unwrap();
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }

    async fn assert_agent_error(expected: &str) {
        let peer = Peer::start().await;
        let error = peer.connect(Credentials::Agent).await.err().unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        let _ = peer.server_finished().await;
    }

    async fn continues_after_a_refused_agent_signature(
        agent: &mut AgentClient<tokio::net::UnixStream>,
    ) {
        use russh::keys::agent::Constraint;

        let refused = fixture_key(3);
        let accepted = fixture_key(2);
        agent.remove_identity(refused.public_key()).await.unwrap();
        agent.remove_identity(accepted.public_key()).await.unwrap();
        agent
            .add_identity(&refused, &[Constraint::Confirm])
            .await
            .unwrap();
        agent.add_identity(&accepted, &[]).await.unwrap();
        assert!(matches!(
            agent
                .sign_request(
                    &refused.public_key().clone().into(),
                    None,
                    b"fixture probe".to_vec()
                )
                .await,
            Err(russh::keys::Error::AgentFailure)
        ));
        super::sftp::browser::interactive::continues_after_refused_agent_signature(
            &refused, &accepted,
        )
        .await;
        agent.remove_identity(refused.public_key()).await.unwrap();
        agent.remove_identity(accepted.public_key()).await.unwrap();
        agent.add_identity(&refused, &[]).await.unwrap();
        agent.add_identity(&accepted, &[]).await.unwrap();
    }

    async fn open_fixture_agent(
        path: &Path,
    ) -> Result<AgentClient<tokio::net::UnixStream>, russh::keys::Error> {
        loop {
            match AgentClient::connect_uds(path).await {
                Ok(agent) => return Ok(agent),
                Err(russh::keys::Error::IO(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    sleep(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[path = "ssh/interoperability.rs"]
mod interoperability;
#[path = "ssh/proxy.rs"]
mod proxy;

#[test]
#[ignore = "requires the Debian Docker fixture's OpenSSH PAM listener"]
fn openssh_mfa() {
    interoperability::check_openssh_mfa();
}

#[test]
#[ignore = "requires the independent OpenSSH jump hosts in the Debian Docker fixture"]
fn openssh_proxyjump() {
    interoperability::jumps::check_openssh_proxyjump();
}
