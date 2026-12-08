//! Allowed agent identities from configured files and their public sidecars.
use std::{
    io,
    path::{Path, PathBuf},
};

use russh::keys::{PrivateKey, PublicKey, parse_public_key_base64};

use super::files;

pub(super) async fn keys(paths: &[PathBuf]) -> io::Result<Vec<PublicKey>> {
    let paths = paths.to_vec();
    files::blocking(move || {
        let mut keys = Vec::with_capacity(paths.len());
        for path in paths {
            if let Some(key) = identity_key(&path).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Could not read SSH identity {}: {error}", path.display()),
                )
            })? {
                keys.push(key);
            }
        }
        Ok(keys)
    })
    .await
}

fn identity_key(path: &Path) -> io::Result<Option<PublicKey>> {
    let key = files::key_bytes(path)?;
    if let Some(public) = key.as_deref().and_then(public_key) {
        return Ok(Some(public));
    }
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(".pub");
    let public = files::key_bytes(Path::new(&sidecar))?
        .as_deref()
        .and_then(public_key);
    Ok(public.or_else(|| {
        let key = PrivateKey::from_openssh(key?.as_ref()).ok()?;
        Some(key.public_key().clone())
    }))
}

fn public_key(bytes: &[u8]) -> Option<PublicKey> {
    // Preserve the pinned russh loader's accepted public-key text forms.
    let line = std::str::from_utf8(bytes)
        .ok()?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?;
    let Some((_, rest)) = line.split_once(char::is_whitespace) else {
        return parse_public_key_base64(line).ok();
    };
    let rest = rest.trim_start();
    let (key, comment) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let mut key = parse_public_key_base64(key).ok()?;
    key.set_comment(comment.trim_start());
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::ssh_key::private::Ed25519Keypair;

    #[tokio::test]
    async fn loads_public_sidecar_and_rejects_oversized_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let identity = temp.path().join("identity");
        let sidecar = temp.path().join("identity.pub");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        key.public_key().write_openssh_file(&sidecar).unwrap();
        let paths = [identity];
        let allowed = keys(&paths).await.unwrap();
        assert_eq!(allowed[0].key_data(), key.public_key().key_data());

        std::fs::OpenOptions::new()
            .write(true)
            .open(&sidecar)
            .unwrap()
            .set_len(256 * 1024 + 1)
            .unwrap();
        let error = keys(&paths).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("256 KiB"), "{error}");
    }
}
