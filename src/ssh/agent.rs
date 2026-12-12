//! Local agent identity selection, authentication and proof for pooled reuse.
use russh::{
    client,
    keys::{
        Algorithm, HashAlg, PublicKey,
        agent::{
            AgentIdentity,
            client::{AgentClient, AgentStream},
        },
        ssh_key::Fingerprint,
    },
};
use std::{io, path::PathBuf};
use tokio::time::timeout;

use super::{
    Authentication, CONNECT_TIMEOUT, ConnectionHandler, Factor, config::KeyPolicy, identity,
    private_key::rsa_hash, rejected_credentials,
};

pub(super) async fn authenticate(
    handle: &mut client::Handle<ConnectionHandler>,
    user: &str,
    allowed: Option<&[PublicKey]>,
    expected: Option<Fingerprint>,
    policy: &KeyPolicy,
) -> io::Result<Option<Factor>> {
    let mut agent = open_agent().await?;
    let identities = agent
        .request_identities()
        .await
        .map_err(agent_inventory_error)?;
    let keys = select_agent_keys(identities, allowed)?;
    for (key, fingerprint) in eligible_keys(keys, policy, expected) {
        let hash = if key.algorithm().is_rsa() {
            let Some(hash) = rsa_hash(handle, policy).await? else {
                continue;
            };
            Some(hash)
        } else {
            None
        };
        let identity = Authentication::Key(fingerprint);
        let result = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await;
        if let Some(factor) = agent_factor(identity, result, handle.is_closed())? {
            return Ok(Some(factor));
        }
    }
    Ok(None)
}

fn agent_inventory_error(error: russh::keys::Error) -> io::Error {
    let kind = match error {
        russh::keys::Error::AgentFailure => io::ErrorKind::Other,
        _ => io::ErrorKind::InvalidData,
    };
    io::Error::new(
        kind,
        format!("Could not list SSH agent identities: {error}"),
    )
}

fn eligible_keys(
    keys: Vec<PublicKey>,
    policy: &KeyPolicy,
    expected: Option<Fingerprint>,
) -> impl Iterator<Item = (PublicKey, Fingerprint)> + '_ {
    keys.into_iter().filter_map(move |key| {
        let fingerprint = key.fingerprint(HashAlg::Sha256);
        (policy.permits(&key) && expected.is_none_or(|expected| fingerprint == expected))
            .then_some((key, fingerprint))
    })
}

fn agent_factor(
    identity: Authentication,
    result: Result<client::AuthResult, russh::AgentAuthError>,
    closed: bool,
) -> io::Result<Option<Factor>> {
    match result {
        Ok(result) if !closed => Ok(Factor::accepted(identity, result)),
        Err(russh::AgentAuthError::Key(russh::keys::Error::AgentFailure)) if !closed => Ok(None),
        Err(error) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SSH agent authentication failed: {error}"),
        )),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "SSH transport closed during agent authentication",
        )),
    }
}

async fn open_agent() -> io::Result<AgentClient<impl AgentStream + Send + Unpin>> {
    #[cfg(unix)]
    let agent = AgentClient::connect_env().await;
    #[cfg(windows)]
    let agent = {
        let socket = std::env::var_os("SSH_AUTH_SOCK")
            .unwrap_or_else(|| r"\\.\pipe\openssh-ssh-agent".into());
        const LOCAL_PIPE: &[u8] = b"\\\\.\\pipe\\";
        if !socket
            .as_encoded_bytes()
            .get(..LOCAL_PIPE.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(LOCAL_PIPE))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH_AUTH_SOCK must name a local Windows named pipe",
            ));
        }
        AgentClient::connect_named_pipe(socket).await
    };
    agent.map_err(|e| io::Error::other(format!("Could not open local SSH agent: {e}")))
}

pub(crate) async fn agent_proves(expected: Fingerprint, allowed: Option<&[PathBuf]>) -> bool {
    timeout(CONNECT_TIMEOUT, prove_agent_key(expected, allowed))
        .await
        .is_ok_and(|result| result.is_ok())
}

async fn prove_agent_key(expected: Fingerprint, allowed: Option<&[PathBuf]>) -> io::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};

    let mut agent = open_agent().await?;
    let identities = agent.request_identities().await.map_err(io::Error::other)?;
    let allowed = if let Some(paths) = allowed {
        Some(identity::keys(paths).await?)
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

#[cfg(test)]
#[test]
fn only_a_signer_refusal_on_a_live_transport_can_continue() {
    use russh::{AgentAuthError, keys::Error};

    let sign_refused = || Err(AgentAuthError::Key(Error::AgentFailure));
    let bad_reply = || Err(AgentAuthError::Key(Error::AgentProtocolError));
    assert!(
        agent_factor(Authentication::Password, sign_refused(), false)
            .unwrap()
            .is_none()
    );
    for (result, closed) in [
        (sign_refused(), true),
        (bad_reply(), false),
        (Err(russh::SendError {}.into()), false),
    ] {
        assert_eq!(
            agent_factor(Authentication::Password, result, closed)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    assert_eq!(
        agent_inventory_error(Error::AgentProtocolError).kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        agent_inventory_error(Error::AgentFailure).kind(),
        io::ErrorKind::Other
    );
    assert_eq!(
        agent_factor(
            Authentication::Password,
            Ok(client::AuthResult::Success),
            true
        )
        .err()
        .unwrap()
        .kind(),
        io::ErrorKind::BrokenPipe
    );
}
