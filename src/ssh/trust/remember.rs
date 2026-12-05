use super::{Files, Verdict, refusal};
use russh::keys::PublicKey;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

impl Files {
    pub(crate) fn confirm(
        &self,
        identity: &str,
        key: &PublicKey,
        remember: bool,
    ) -> io::Result<()> {
        if !remember {
            return self.approve(identity, key).map(|_| ());
        }
        let _lock = self.lock_writer()?;
        if self.approve(identity, key)? {
            return Ok(());
        }
        self.remember_key(identity, key)?;
        match self.load(identity)?.verify(key) {
            Verdict::Known => Ok(()),
            verdict => Err(refusal(verdict, identity)),
        }
    }

    fn remember_key(&self, identity: &str, key: &PublicKey) -> io::Result<()> {
        let target = self.write_target()?;
        let line = format!(
            "\n{} {}\n",
            if self.hash {
                hashed_name(identity)?
            } else {
                identity.to_owned()
            },
            key.to_openssh().map_err(io::Error::other)?
        );
        append(&target, line.as_bytes())
    }

    fn lock_writer(&self) -> io::Result<fs::File> {
        let directory = self
            .user_target()?
            .parent()
            .ok_or_else(|| io::Error::other("Missing known_hosts parent directory"))?;
        let mut create = fs::DirBuilder::new();
        create.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            create.mode(0o700);
        }
        create.create(directory)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("tfm-known-hosts.lock"))?;
        // Avoid indefinitely blocking a connection behind another writer.
        if lock.try_lock().is_err() {
            return Err(io::Error::other("Could not lock known_hosts for writing"));
        }
        Ok(lock)
    }

    fn approve(&self, identity: &str, key: &PublicKey) -> io::Result<bool> {
        match self.load(identity)?.verify(key) {
            Verdict::Known => Ok(true),
            Verdict::Unknown => Ok(false),
            verdict => Err(refusal(verdict, identity)),
        }
    }

    fn user_target(&self) -> io::Result<&Path> {
        self.user.as_deref().ok_or_else(|| {
            io::Error::other("SSH config has no writable UserKnownHostsFile; choose Trust once")
        })
    }

    fn write_target(&self) -> io::Result<std::path::PathBuf> {
        let target = canonical_target(self.user_target()?)?;
        self.require_distinct(&target)?;
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_file() => Ok(target),
            Ok(_) => Err(io::Error::other("User known_hosts must be a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
            Err(error) => Err(error),
        }
    }

    fn require_distinct(&self, target: &Path) -> io::Result<()> {
        let object = crate::fs::inspect_identity(target)
            .identity
            .and_then(|value| value.object);
        for path in self.paths.iter().skip(1) {
            if aliases(path, target, object)? {
                return Err(io::Error::other(
                    "User known_hosts overlaps another trust file",
                ));
            }
        }
        Ok(())
    }
}

fn canonical_target(user: &Path) -> io::Result<std::path::PathBuf> {
    let parent = user
        .parent()
        .ok_or_else(|| io::Error::other("Missing known_hosts parent directory"))?
        .canonicalize()?;
    Ok(parent.join(
        user.file_name()
            .ok_or_else(|| io::Error::other("Missing known_hosts filename"))?,
    ))
}

fn hashed_name(identity: &str) -> io::Result<String> {
    use ring::{
        hmac,
        rand::{SecureRandom, SystemRandom},
    };
    let mut salt = [0; 20];
    SystemRandom::new()
        .fill(&mut salt)
        .map_err(|_| io::Error::other("Could not generate known_hosts salt"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    let digest = hmac::sign(&key, identity.as_bytes());
    Ok(super::HostPatterns::HashedName {
        salt: salt.into(),
        hash: digest.as_ref().try_into().expect("SHA-1 produces 20 bytes"),
    }
    .to_string())
}

fn aliases(path: &Path, target: &Path, object: Option<(u64, u64)>) -> io::Result<bool> {
    let path = match path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(path
                .parent()
                .and_then(|p| p.canonicalize().ok())
                .zip(path.file_name())
                .is_some_and(|(parent, name)| parent.join(name) == target));
        }
        Err(error) => return Err(error),
    };
    let other = crate::fs::inspect_identity(&path)
        .identity
        .and_then(|value| value.object);
    Ok(path == target || object.is_some() && object == other)
}

fn append(path: &Path, line: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    match options.open(path) {
        Ok(mut file) => {
            require_single_file(&file)?;
            file.write_all(line)?;
            file.sync_data()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().expect("user SSH directory"))?;
            file.write_all(line)?;
            file.as_file().sync_data()?;
            file.persist_noclobber(path)?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn require_single_file(file: &fs::File) -> io::Result<()> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let single = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    };
    #[cfg(windows)]
    let single = {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && winapi_util::file::information(file)?.number_of_links() == 1
    };
    if metadata.is_file() && single {
        Ok(())
    } else {
        Err(io::Error::other(
            "User known_hosts must be a regular file without links",
        ))
    }
}
