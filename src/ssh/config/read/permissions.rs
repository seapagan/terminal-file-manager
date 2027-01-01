use super::Source;
use std::{fs::File, io, os::unix::fs::MetadataExt};

pub(super) fn check(
    file: &File,
    source: Source<'_>,
    allow_group_writable_config: bool,
) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !trusted_owner(metadata.uid(), nix::unistd::getuid().as_raw(), source) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Untrusted SSH configuration file owner",
        ));
    }
    check_mode(metadata.mode(), source, allow_group_writable_config)
}

fn check_mode(mode: u32, source: Source<'_>, allow_group_writable_config: bool) -> io::Result<()> {
    let message = if mode & 0o002 != 0 {
        "Unsafe write permissions. Remove other write access (chmod o-w)."
    } else if mode & 0o020 == 0 {
        return Ok(());
    } else {
        // Group writers can change routes and trust files. Only trusted TFM settings
        // can opt in for user files. System includes inherit the strict system policy.
        match source {
            Source::User(_) if allow_group_writable_config => return Ok(()),
            Source::User(_) => {
                "Group-writable. Use chmod g-w or set ssh.allow_group_writable_config = true in TFM config."
            }
            Source::System(_) => {
                "Group-writable system config. Remove group write access (chmod g-w)."
            }
        }
    };
    Err(io::Error::new(io::ErrorKind::PermissionDenied, message))
}

fn trusted_owner(owner: u32, local: u32, source: Source<'_>) -> bool {
    owner == 0 || (matches!(source, Source::User(_)) && owner == local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn opt_in_cannot_allow_group_writes_to_system_files_or_world_writes() {
        let base = Path::new("");
        let system = Source::System(base);
        let error = check_mode(0o664, system, true).unwrap_err().to_string();
        assert!(error.contains("chmod g-w"), "{error}");
        assert!(!error.contains("allow_group_writable_config"), "{error}");
        for source in [Source::User(base), system] {
            assert!(check_mode(0o646, source, true).is_err());
            assert!(check_mode(0o666, source, true).is_err());
        }
    }

    #[test]
    fn trusts_only_root_or_the_user_for_user_configuration() {
        let base = Path::new("");
        let user = Source::User(base);
        let system = Source::System(base);
        assert!(trusted_owner(0, 1000, user));
        assert!(trusted_owner(1000, 1000, user));
        assert!(!trusted_owner(1001, 1000, user));
        assert!(trusted_owner(0, 1000, system));
        assert!(!trusted_owner(1000, 1000, system));
        assert!(!trusted_owner(1001, 0, system));
    }
}
