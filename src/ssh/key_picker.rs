//! Search local SSH identities without loading or decrypting private keys.
use std::{
    fs::{self, File},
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
        if regular_target(&entry, &path)? && has_key_header(&path) {
            keys.push(path);
        }
    }
    keys.sort();
    Ok(keys)
}

fn regular_target(entry: &fs::DirEntry, path: &Path) -> io::Result<bool> {
    let kind = entry.file_type()?;
    if kind.is_symlink() {
        return Ok(fs::metadata(path).is_ok_and(|target| target.is_file()));
    }
    Ok(kind.is_file())
}

fn has_key_header(path: &Path) -> bool {
    let mut header = [0_u8; 37];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && [
            b"-----BEGIN OPENSSH PRIVATE KEY-----".as_slice(),
            b"-----BEGIN RSA PRIVATE KEY-----",
            b"-----BEGIN EC PRIVATE KEY-----",
            b"-----BEGIN PRIVATE KEY-----",
            b"-----BEGIN ENCRYPTED PRIVATE KEY-----",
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

        assert_eq!(scan(&ssh).unwrap(), vec![link]);
    }
}
