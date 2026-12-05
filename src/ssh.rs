//! Direct SSH connections authenticated against a caller-supplied host public key.
pub(crate) mod capabilities;
mod channels;
pub(crate) mod config;
pub(crate) mod profiles;

pub(crate) mod dialog;
pub(crate) mod endpoint;
mod factor;
mod handshake;
pub(crate) mod history;
mod interactive;
pub(crate) use factor::Factor;
pub(crate) mod key_picker;
mod private_key;
pub(crate) use private_key::{key_load_error, read_private_key};
use private_key::{private_key, rsa_hash};
mod sftp;
pub use sftp::{SftpCommit, SftpMetadata, SftpMutation, SftpStage};
pub(crate) mod trust;

use std::{
    io,
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

use russh::{
    Disconnect, client,
    keys::{
        Algorithm, HashAlg, PublicKey, PublicKeyOrCertificate,
        agent::{
            AgentIdentity,
            client::{AgentClient, AgentStream},
        },
        ssh_key::Fingerprint,
    },
};
use tokio::time::timeout;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A single authentication method for a direct SSH connection.
pub enum Credentials<'a> {
    /// An OpenSSH private key file and, when needed, its passphrase.
    PrivateKey {
        /// File containing the private key.
        path: &'a Path,
        /// Passphrase for the encrypted key.
        passphrase: Option<&'a str>,
    },
    /// The local SSH agent.
    Agent,
    /// The password for the specified user.
    Password(&'a str),
}

/// An authenticated SSH session.
pub struct Session {
    handle: Arc<client::Handle<PinnedHost>>,
    opens: channels::Openers,
    forward: tokio::sync::Mutex<Option<handshake::Forward>>,
    capacity: capabilities::Capacity,
    jumps: Vec<Session>,
    host_key: PublicKey,
    authentication: Option<Authentication>,
    ignore: Box<tokio::sync::Mutex<sftp::rules::Cache>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Authentication {
    Password,
    Key(russh::keys::ssh_key::Fingerprint),
    Interactive,
    KeyMfa(russh::keys::ssh_key::Fingerprint),
    PasswordMfa,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FilesystemIdentity {
    pub host_key: russh::keys::ssh_key::Fingerprint,
    pub authentication: Authentication,
}

impl Session {
    /// Connect to the explicit endpoint, verify the server key and authenticate.
    ///
    /// The caller must obtain the trusted host public key independently.
    ///
    /// # Errors
    /// Returns an error for a transport failure, host-key mismatch, time limit
    /// or unsuccessful authentication.
    pub async fn connect(
        host: &str,
        port: u16,
        user: &str,
        trusted_key: PublicKey,
        credentials: Credentials<'_>,
    ) -> io::Result<Self> {
        let mut session = Self::negotiate(
            host,
            port,
            PinnedHost::Pinned(trusted_key),
            &russh::Preferred::DEFAULT,
            None,
        )
        .await?;
        session.login(user, credentials).await?;
        Ok(session)
    }

    async fn negotiate(
        host: &str,
        port: u16,
        check: PinnedHost,
        preferred: &russh::Preferred,
        via: Option<&Self>,
    ) -> io::Result<Self> {
        let config = check.config(preferred.clone())?;
        let proof = match &check {
            PinnedHost::Pinned(key) => Ok(key.clone()),
            PinnedHost::Known(_, observation) => Err(observation.clone()),
        };
        let handle = timeout(CONNECT_TIMEOUT, async {
            match via {
                Some(parent) => handshake::forward(config, (host, port), check, parent).await,
                None => handshake::connect(config, (host, port), check).await,
            }
        })
        .await
        .map_err(|_| timed_out("SSH connection timed out"))?
        .map_err(connection_error)?;
        let host_key = match proof {
            Ok(key) => key,
            Err(observation) => match observation.get() {
                Some(HostObservation::Accepted(key)) => key.clone(),
                _ => return Err(io::Error::other("Verified SSH host key is unavailable")),
            },
        };
        Ok(Self {
            handle: Arc::new(handle),
            opens: Default::default(),
            forward: Default::default(),
            capacity: Default::default(),
            jumps: Vec::new(),
            host_key,
            authentication: None,
            ignore: Default::default(),
        })
    }

    async fn login(&mut self, user: &str, credentials: Credentials<'_>) -> io::Result<()> {
        let factor = self.first_factor(user, credentials, None).await?;
        self.finish(factor.complete()?);
        Ok(())
    }

    pub(crate) fn finish(&mut self, authentication: Authentication) {
        self.authentication = Some(authentication);
    }

    pub(crate) async fn first_factor(
        &mut self,
        user: &str,
        credentials: Credentials<'_>,
        expected_key: Option<Fingerprint>,
    ) -> io::Result<Factor> {
        timeout(
            CONNECT_TIMEOUT,
            authenticate(
                self.authentication_handle(),
                user,
                credentials,
                expected_key,
            ),
        )
        .await
        .map_err(|_| timed_out("SSH authentication timed out"))?
    }

    pub(crate) async fn agent_factor(
        &mut self,
        user: &str,
        paths: Option<&[std::path::PathBuf]>,
        expected: Option<Fingerprint>,
    ) -> io::Result<Factor> {
        let allowed = match paths {
            Some(paths) => Some(identity_keys(paths).await?),
            None => None,
        };
        timeout(
            CONNECT_TIMEOUT,
            agent(
                self.authentication_handle(),
                user,
                allowed.as_deref(),
                expected,
            ),
        )
        .await
        .map_err(|_| timed_out("SSH authentication timed out"))??
        .ok_or_else(rejected_credentials)
    }

    pub(crate) fn filesystem_identity(&self) -> FilesystemIdentity {
        FilesystemIdentity {
            host_key: self.host_key.fingerprint(HashAlg::Sha256),
            authentication: self
                .authentication
                .clone()
                .expect("authenticated SSH session"),
        }
    }

    /// Send SSH disconnect and wait for the local SSH transport to close.
    ///
    /// # Errors
    /// Returns an error if disconnect cannot be sent or the transport fails to close.
    pub async fn disconnect(mut self) -> io::Result<()> {
        let jumps = std::mem::take(&mut self.jumps);
        // Leave time for the remaining transports even if an inner hop stalls.
        let budget = if jumps.is_empty() {
            DISCONNECT_TIMEOUT
        } else {
            Duration::from_secs(4) / (jumps.len() as u32 + 1)
        };
        let mut result = Ok(());
        for session in std::iter::once(self).chain(jumps.into_iter().rev()) {
            // Russh waits only for an answer during keyboard-interactive.
            // Dropping the unauthenticated handle releases that wait.
            if session.authentication.is_some() && !session.handle.is_closed() {
                let closed = timeout(budget, session.close_transport(budget))
                    .await
                    .map_err(|_| timed_out("SSH disconnect timed out"))
                    .and_then(|result| result);
                result = result.and(closed);
            }
        }
        result
    }
    async fn close_transport(mut self, budget: Duration) -> io::Result<()> {
        self.opens.stop().await;
        let forwarded = timeout(budget / 3, handshake::close_forward(self.forward.get_mut()))
            .await
            .map_err(|_| timed_out("SSH forwarding channel closure timed out"))
            .and_then(|result| result.map_err(io::Error::other));
        // An abandoned handshake pump cannot enqueue a channel CLOSE after the ping.
        handshake::stop_forward(self.forward.get_mut()).await;
        let handle = Arc::into_inner(self.handle).expect("SSH open tasks have stopped");
        forwarded.and(close(handle, budget).await)
    }

    fn authentication_handle(&mut self) -> &mut client::Handle<PinnedHost> {
        Arc::get_mut(&mut self.handle).expect("SSH authentication precedes channel use")
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.handle.is_closed() || self.jumps.iter().any(|hop| hop.handle.is_closed())
    }

    pub(crate) fn jumps(&self) -> &[Self] {
        &self.jumps
    }

    pub(crate) fn with_jumps(mut self, jumps: Vec<Self>) -> Self {
        self.jumps = jumps;
        self
    }

    pub(crate) fn host_key(&self) -> &PublicKey {
        &self.host_key
    }

    pub(crate) fn authentication(&self) -> &Authentication {
        self.authentication
            .as_ref()
            .expect("authenticated SSH session")
    }
}

enum HostObservation {
    Accepted(PublicKey),
    FirstUse(PublicKey),
    Refused(trust::Verdict),
}

enum PinnedHost {
    Pinned(PublicKey),
    Known(trust::Records, Arc<OnceLock<HostObservation>>),
}

impl client::Handler for PinnedHost {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        match self {
            Self::Pinned(trusted) => Ok(trusted.key_data() == key.key_data()),
            Self::Known(records, observation) => {
                use trust::Verdict::{Known, Unknown};
                let observed = match records.verify(key) {
                    Known => HostObservation::Accepted(key.clone()),
                    Unknown => HostObservation::FirstUse(key.clone()),
                    verdict => HostObservation::Refused(verdict),
                };
                let accepted = matches!(observed, HostObservation::Accepted(_));
                let _ = observation.set(observed);
                Ok(accepted)
            }
        }
    }
}

impl PinnedHost {
    fn config(&self, preferred: russh::Preferred) -> io::Result<client::Config> {
        // Authentication has its own deadlines for network replies and user input.
        // Russh keepalives monitor idle connections after authentication.
        let mut config = client::Config {
            preferred,
            keepalive_interval: Some(Duration::from_secs(5)),
            keepalive_max: 2,
            ..client::Config::default()
        };
        let preferred = config.preferred.key.to_mut();
        preferred.retain(modern_host_key);
        match self {
            Self::Pinned(key) => preferred.retain(|candidate| agrees(key, candidate)),
            Self::Known(records, _) => {
                preferred.sort_by_key(|candidate| {
                    !records.keys().iter().any(|key| agrees(key, candidate))
                });
            }
        }
        if preferred.is_empty() {
            return Err(io::Error::other("unsupported trusted SSH host key type"));
        }
        Ok(config)
    }
}

fn modern_host_key(candidate: &Algorithm) -> bool {
    matches!(
        candidate,
        Algorithm::Ed25519
            | Algorithm::Ecdsa { .. }
            | Algorithm::Rsa { hash: Some(_) }
            | Algorithm::SkEd25519
            | Algorithm::SkEcdsaSha2NistP256
    )
}

fn agrees(key: &PublicKey, candidate: &Algorithm) -> bool {
    key.algorithm() == *candidate
        || key.algorithm().is_rsa() && matches!(candidate, Algorithm::Rsa { .. })
}

fn connection_error(error: russh::Error) -> io::Error {
    match error {
        russh::Error::UnknownKey => io::Error::other(
            "SSH host key mismatch. Verify the server and your trusted public key independently.",
        ),
        error => io::Error::other(format!("SSH connection failed: {error}")),
    }
}

async fn authenticate(
    handle: &mut client::Handle<PinnedHost>,
    user: &str,
    credentials: Credentials<'_>,
    expected_key: Option<Fingerprint>,
) -> io::Result<Factor> {
    let accepted = match credentials {
        Credentials::PrivateKey { path, passphrase } => {
            private_key(handle, user, path, passphrase, expected_key).await?
        }
        Credentials::Password(password) => Factor::accepted(
            Authentication::Password,
            handle
                .authenticate_password(user, password)
                .await
                .map_err(|e| {
                    io::Error::other(format!("SSH password authentication failed: {e}"))
                })?,
        ),
        Credentials::Agent => agent(handle, user, None, None).await?,
    };
    accepted.ok_or_else(rejected_credentials)
}

fn rejected_credentials() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "SSH server rejected the credentials or requires another authentication factor",
    )
}

fn identity_key(path: &Path) -> Option<PublicKey> {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(".pub");
    russh::keys::load_public_key(path)
        .ok()
        .or_else(|| russh::keys::load_public_key(sidecar).ok())
        .or_else(|| {
            russh::keys::PrivateKey::read_openssh_file(path)
                .ok()
                .map(|key| key.public_key().clone())
        })
}

async fn identity_keys(paths: &[std::path::PathBuf]) -> io::Result<Vec<PublicKey>> {
    let paths = paths.to_vec();
    tokio::task::spawn_blocking(move || {
        paths.iter().filter_map(|path| identity_key(path)).collect()
    })
    .await
    .map_err(io::Error::other)
}

async fn agent(
    handle: &mut client::Handle<PinnedHost>,
    user: &str,
    allowed: Option<&[PublicKey]>,
    expected: Option<Fingerprint>,
) -> io::Result<Option<Factor>> {
    let mut agent = open_agent().await?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| io::Error::other(format!("Could not list SSH agent identities: {e}")))?;
    let keys = select_agent_keys(identities, allowed)?;
    for key in keys
        .into_iter()
        .filter(|key| expected.is_none_or(|expected| key.fingerprint(HashAlg::Sha256) == expected))
    {
        let hash = if key.algorithm().is_rsa() {
            let Some(hash) = rsa_hash(handle).await? else {
                continue;
            };
            Some(hash)
        } else {
            None
        };
        let identity = Authentication::Key(key.fingerprint(HashAlg::Sha256));
        let result = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            .map_err(|e| io::Error::other(format!("SSH agent authentication failed: {e}")))?;
        if let Some(factor) = Factor::accepted(identity, result) {
            return Ok(Some(factor));
        }
    }
    Ok(None)
}

async fn open_agent() -> io::Result<AgentClient<impl AgentStream + Send + Unpin>> {
    #[cfg(unix)]
    let agent = AgentClient::connect_env().await;
    #[cfg(windows)]
    let agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await;
    agent.map_err(|e| io::Error::other(format!("Could not open local SSH agent: {e}")))
}

pub(crate) async fn agent_proves(
    expected: russh::keys::ssh_key::Fingerprint,
    allowed: Option<&[std::path::PathBuf]>,
) -> bool {
    timeout(CONNECT_TIMEOUT, prove_agent_key(expected, allowed))
        .await
        .is_ok_and(|result| result.is_ok())
}

async fn prove_agent_key(
    expected: russh::keys::ssh_key::Fingerprint,
    allowed: Option<&[std::path::PathBuf]>,
) -> io::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};

    let mut agent = open_agent().await?;
    let identities = agent.request_identities().await.map_err(io::Error::other)?;
    let allowed = if let Some(paths) = allowed {
        Some(identity_keys(paths).await?)
    } else {
        None
    };
    let key = select_agent_keys(identities, allowed.as_deref())?
        .into_iter()
        .find(|key| key.fingerprint(HashAlg::Sha256) == expected)
        .ok_or_else(rejected_credentials)?;
    let mut nonce = [0; 32];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| rejected_credentials())?;
    let hash = key.algorithm().is_rsa().then_some(HashAlg::Sha256);
    let signature = agent
        .sign_request_signature(&key, hash, &nonce)
        .await
        .map_err(io::Error::other)?;
    if signature.algorithm() == (Algorithm::Rsa { hash: None }) {
        return Err(rejected_credentials());
    }
    russh::keys::signature::Verifier::verify(&key, &nonce, &signature).map_err(io::Error::other)
}

fn select_agent_keys(
    identities: Vec<AgentIdentity>,
    allowed: Option<&[PublicKey]>,
) -> io::Result<Vec<PublicKey>> {
    let keys: Vec<_> = identities.into_iter().filter_map(plain_agent_key).collect();
    let keys = match allowed {
        Some(allowed) => allowed
            .iter()
            .filter_map(|expected| {
                keys.iter()
                    .find(|key| key.key_data() == expected.key_data())
                    .cloned()
            })
            .collect(),
        None => keys,
    };
    if keys.is_empty() {
        let reason = if allowed.is_some() {
            "The SSH agent has no key matching an IdentityFile configured for this host"
        } else {
            "The local SSH agent has no plain public keys. Load a key first."
        };
        return Err(io::Error::other(reason));
    }
    Ok(keys)
}

fn plain_agent_key(identity: AgentIdentity) -> Option<PublicKey> {
    match identity {
        AgentIdentity::PublicKey { key, .. } => Some(key),
        AgentIdentity::Certificate { .. } => None,
    }
}

async fn send_disconnect(handle: &client::Handle<PinnedHost>) -> io::Result<()> {
    handle
        .disconnect(Disconnect::ByApplication, "Client finished", "")
        .await
        .map_err(|e| io::Error::other(format!("Could not send SSH disconnect: {e}")))
}

async fn close(handle: client::Handle<PinnedHost>, budget: Duration) -> io::Result<()> {
    // A keepalive reply drains preceding channel traffic before russh exits its
    // read loop on DISCONNECT. Leave time for disconnect if the peer stalls.
    let _ = timeout(budget / 2, handle.send_ping()).await;
    send_disconnect(&handle).await?;
    match handle.await {
        // Russh reports Disconnect when its local disconnect loop has finished.
        Ok(()) | Err(russh::Error::Disconnect) => Ok(()),
        Err(e) => Err(io::Error::other(format!(
            "SSH transport failed while closing: {e}"
        ))),
    }
}

fn timed_out(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, message)
}
