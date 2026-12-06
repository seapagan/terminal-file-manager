//! Search local SSH identities without loading or decrypting private keys.
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use super::dialog::Search;

pub(crate) enum Picker {
    Requested,
    Loading,
    Search(Search<PathBuf>),
}

pub(crate) fn home() -> io::Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| io::Error::other("Could not find your home folder for SSH"))
}

pub(crate) fn expand(path: &Path, home: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map_or_else(|_| path.to_path_buf(), |relative| home.join(relative))
}

pub(crate) fn scan(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut keys = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if has_key_header(&path) {
            keys.push(path);
        }
    }
    keys.sort();
    Ok(keys)
}

fn has_key_header(path: &Path) -> bool {
    let Ok(Some(mut file)) = super::files::regular(path) else {
        return false;
    };
    let mut header = russh::CryptoVec::new_zeroed(37);
    file.read_exact(&mut header).is_ok()
        && [
            b"-----BEGIN OPENSSH PRIVATE KEY-----".as_slice(),
            b"-----BEGIN RSA PRIVATE KEY-----",
            b"-----BEGIN EC PRIVATE KEY-----",
            b"-----BEGIN PRIVATE KEY-----",
            b"-----BEGIN ENCRYPTED PRIVATE KEY-----",
            b"PuTTY-User-Key-File-2: ",
            b"PuTTY-User-Key-File-3: ",
        ]
        .iter()
        .any(|prefix| header.starts_with(prefix))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use russh::keys::{
        PrivateKey,
        ssh_key::{LineEnding, private::Ed25519Keypair},
    };
    use std::os::unix::fs::symlink;

    #[test]
    fn keeps_the_link_path_and_skips_broken_and_non_key_targets() {
        let root = tempfile::tempdir().unwrap();
        let ssh = root.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let key_file = root.path().join("key");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[11; 32]));
        fs::write(
            &key_file,
            key.to_openssh(LineEnding::LF).unwrap().as_bytes(),
        )
        .unwrap();
        let link = ssh.join("link");
        symlink(&key_file, &link).unwrap();
        let non_key = root.path().join("text");
        fs::write(&non_key, "ordinary text").unwrap();
        symlink(non_key, ssh.join("text")).unwrap();
        symlink(root.path().join("missing"), ssh.join("broken")).unwrap();
        symlink(root.path(), ssh.join("directory")).unwrap();
        nix::unistd::mkfifo(
            &ssh.join("pipe"),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();

        assert_eq!(scan(&ssh).unwrap(), vec![link]);
    }
}

#[cfg(test)]
#[test]
fn discovers_supported_putty_headers_without_relying_on_the_extension() {
    let root = tempfile::tempdir().unwrap();
    for (version, name) in [(2, "first"), (3, "second.ppk"), (4, "unsupported.ppk")] {
        fs::write(
            root.path().join(name),
            format!("PuTTY-User-Key-File-{version}: ssh-ed25519\nEncryption: none\n"),
        )
        .unwrap();
    }
    fs::write(root.path().join("not-a-key.ppk"), "ordinary text").unwrap();
    assert_eq!(
        scan(root.path()).unwrap(),
        [root.path().join("first"), root.path().join("second.ppk")]
    );
}
