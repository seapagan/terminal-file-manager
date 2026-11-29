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
        let target = self.write_target()?;
        let line = format!(
            "\n{identity} {}\n",
            key.to_openssh().map_err(io::Error::other)?
        );
        append(&target, line.as_bytes())?;
        match self.load(identity)?.verify(key) {
            Verdict::Known => Ok(()),
            verdict => Err(refusal(verdict, identity)),
        }
    }

    fn lock_writer(&self) -> io::Result<fs::File> {
        let directory = self.user.parent().expect("user SSH directory");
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

    fn write_target(&self) -> io::Result<std::path::PathBuf> {
        let parent = self
            .user
            .parent()
            .expect("user SSH directory")
            .canonicalize()?;
        let target = parent.join("known_hosts");
        let object = crate::fs::inspect_identity(&target)
            .identity
            .and_then(|value| value.object);
        for path in self.paths.iter().skip(1) {
            if aliases(path, &target, object)? {
                return Err(io::Error::other(
                    "User known_hosts overlaps another trust file",
                ));
            }
        }
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_file() => Ok(target),
            Ok(_) => Err(io::Error::other("User known_hosts must be a regular file")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(target),
            Err(error) => Err(error),
        }
    }
}

fn aliases(path: &Path, target: &Path, object: Option<(u64, u64)>) -> io::Result<bool> {
    let path = match path.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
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
