use std::{io, path::Path, sync::Arc};

use russh::{
    CryptoVec, client,
    keys::{
        Error as KeyError, HashAlg, PrivateKey, PrivateKeyWithHashAlg, load_secret_key,
        ssh_key::Fingerprint,
    },
};
use tokio::time::timeout;

use super::{
    Authentication, CONNECT_TIMEOUT, Factor, PinnedHost, Session, dialog, rejected_credentials,
    timed_out,
};

impl Session {
    pub(crate) async fn key_factor(
        &mut self,
        user: &str,
        key: PrivateKey,
        expected: Option<Fingerprint>,
    ) -> io::Result<Factor> {
        timeout(
            CONNECT_TIMEOUT,
            sign(self.authentication_handle(), user, key, expected),
        )
        .await
        .map_err(|_| timed_out("SSH authentication timed out"))??
        .ok_or_else(rejected_credentials)
    }
}

pub(super) async fn private_key(
    handle: &mut client::Handle<PinnedHost>,
    user: &str,
    path: &Path,
    passphrase: Option<&str>,
    expected: Option<Fingerprint>,
) -> io::Result<Option<Factor>> {
    let key = read_private_key(path, passphrase)
        .await
        .map_err(|error| key_load_error(path, error))?;
    sign(handle, user, key, expected).await
}

async fn sign(
    handle: &mut client::Handle<PinnedHost>,
    user: &str,
    key: PrivateKey,
    expected: Option<Fingerprint>,
) -> io::Result<Option<Factor>> {
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256);
    if expected.is_some_and(|expected| expected != fingerprint) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH private key changed since the pane was connected",
        ));
    }
    let hash = if key.algorithm().is_rsa() {
        Some(rsa_hash(handle).await?.ok_or_else(|| {
            io::Error::other("SSH server offers no RSA/SHA-2 signature algorithm")
        })?)
    } else {
        None
    };
    let identity = Authentication::Key(fingerprint);
    handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await
        .map_err(|e| io::Error::other(format!("SSH private-key authentication failed: {e}")))
        .map(|result| Factor::accepted(identity, result))
}

pub(crate) async fn read_private_key(
    path: &Path,
    passphrase: Option<&str>,
) -> Result<PrivateKey, KeyError> {
    let path = path.to_path_buf();
    let passphrase = passphrase.map(CryptoVec::from);
    let read = tokio::task::spawn_blocking(move || {
        if !std::fs::metadata(&path)?.is_file() {
            return Err(KeyError::CouldNotReadKey);
        }
        let passphrase = passphrase.as_ref().map(dialog::secret_text);
        load_secret_key(&path, passphrase)
    });
    timeout(CONNECT_TIMEOUT, read)
        .await
        .map_err(|_| timed_out("Reading SSH private key timed out"))?
        .map_err(io::Error::other)?
}

pub(crate) fn key_load_error(path: &Path, error: KeyError) -> io::Error {
    let kind = match &error {
        KeyError::IO(error) => error.kind(),
        _ => io::ErrorKind::Other,
    };
    io::Error::new(
        kind,
        format!("Could not load SSH private key {}: {error}", path.display()),
    )
}

pub(super) async fn rsa_hash(handle: &client::Handle<PinnedHost>) -> io::Result<Option<HashAlg>> {
    let supported = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| io::Error::other(format!("Could not determine SSH RSA algorithms: {e}")))?;
    // Some(None) is the legacy SHA-1 choice. When no list is available,
    // try SHA-256 once. An authentication failure never selects SHA-1.
    Ok(supported.unwrap_or(Some(HashAlg::Sha256)))
}
