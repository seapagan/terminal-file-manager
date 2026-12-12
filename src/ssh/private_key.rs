use std::{io, path::Path, sync::Arc};

use russh::{
    CryptoVec, client,
    keys::{
        Error as KeyError, HashAlg, PrivateKey, PrivateKeyWithHashAlg, decode_secret_key,
        ssh_key::Fingerprint,
    },
};
use tokio::time::timeout;

use super::{
    Authentication, CONNECT_TIMEOUT, ConnectionHandler, Factor, Session, config::KeyPolicy, dialog,
    files, rejected_credentials, timed_out,
};

impl Session {
    pub(crate) async fn key_factor(
        &mut self,
        user: &str,
        key: PrivateKey,
        expected: Option<Fingerprint>,
    ) -> io::Result<Factor> {
        let policy = self.key_policy.clone();
        timeout(
            CONNECT_TIMEOUT,
            sign(self.authentication_handle(), user, key, expected, &policy),
        )
        .await
        .map_err(|_| timed_out("SSH authentication timed out"))??
        .ok_or_else(rejected_credentials)
    }
}

pub(super) async fn private_key(
    handle: &mut client::Handle<ConnectionHandler>,
    user: &str,
    path: &Path,
    passphrase: Option<&str>,
    expected: Option<Fingerprint>,
    policy: &KeyPolicy,
) -> io::Result<Option<Factor>> {
    let key = read_private_key(path, passphrase)
        .await
        .map_err(|error| key_load_error(path, error))?;
    sign(handle, user, key, expected, policy).await
}

async fn sign(
    handle: &mut client::Handle<ConnectionHandler>,
    user: &str,
    key: PrivateKey,
    expected: Option<Fingerprint>,
    policy: &KeyPolicy,
) -> io::Result<Option<Factor>> {
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256);
    if expected.is_some_and(|expected| expected != fingerprint) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH private key changed since the pane was connected",
        ));
    }
    if !policy.permits(key.public_key()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH private key is excluded by the configured key policy",
        ));
    }
    let hash = if key.algorithm().is_rsa() {
        Some(rsa_hash(handle, policy).await?.ok_or_else(|| {
            io::Error::other("SSH server offers no permitted RSA/SHA-2 signature algorithm")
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
    files::blocking(move || {
        let bytes = files::private_key_bytes(&path)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SSH private key not found"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let passphrase = passphrase.as_ref().map(dialog::secret_text);
        decode_secret_key(text, passphrase)
    })
    .await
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

pub(super) async fn rsa_hash(
    handle: &client::Handle<ConnectionHandler>,
    policy: &KeyPolicy,
) -> io::Result<Option<HashAlg>> {
    let supported = handle
        .best_supported_rsa_hash()
        .await
        .map_err(|e| io::Error::other(format!("Could not determine SSH RSA algorithms: {e}")))?;
    Ok(select_rsa_hash(policy, supported))
}

pub(super) fn select_rsa_hash(
    policy: &KeyPolicy,
    supported: Option<Option<HashAlg>>,
) -> Option<HashAlg> {
    // Russh exposes the strongest advertised RSA hash. If policy excludes
    // SHA-512, let the unsigned public-key offer negotiate allowed SHA-256.
    // Some(None) is an explicit legacy SHA-1-only offer and is never used.
    match supported {
        Some(Some(best)) if policy.permits_rsa_hash(best) => Some(best),
        Some(Some(HashAlg::Sha512)) if policy.permits_rsa_hash(HashAlg::Sha256) => {
            Some(HashAlg::Sha256)
        }
        None if policy.permits_rsa_hash(HashAlg::Sha256) => Some(HashAlg::Sha256),
        None => policy.rsa_hashes().next(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::ssh_key::{LineEnding, private::Ed25519Keypair};

    #[tokio::test]
    async fn refuses_oversized_key_file_with_otherwise_valid_key() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("identity");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[13; 32]));
        key.write_openssh_file(&path, LineEnding::LF).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(256 * 1024 + 1)
            .unwrap();

        let error = read_private_key(&path, None).await.err().unwrap();
        assert!(error.to_string().contains("256 KiB"), "{error}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_exposed_private_key_but_allows_a_public_sidecar() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("identity");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[14; 32]));
        key.write_openssh_file(&path, LineEnding::LF).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_private_key(&path, None).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            "SSH private key permissions are too open"
        );
        key.public_key()
            .write_openssh_file(path.with_extension("pub"))
            .unwrap();
        let allowed = super::super::identity::keys(std::slice::from_ref(&path))
            .await
            .unwrap();
        assert_eq!(allowed[0].key_data(), key.public_key().key_data());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read_private_key(&path, None).await.is_ok());
    }
}
