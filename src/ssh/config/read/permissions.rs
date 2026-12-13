use super::Source;
use std::{fs::File, io, os::unix::fs::MetadataExt};

pub(super) fn check(file: &File, source: Source<'_>) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !trusted_owner(metadata.uid(), nix::unistd::getuid().as_raw(), source) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Untrusted SSH configuration file owner",
        ));
    }
    // Respect administrator-defined group access. Debian's user-group-modes.patch
    // permits private groups. TFM permits group writes without enumerating accounts,
    // which can be expensive or incomplete with LDAP, Active Directory or other directories.
    // https://sources.debian.org/patches/openssh/1%3A10.0p1-7%2Bdeb13u4/user-group-modes.patch/
    if metadata.mode() & 0o002 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe SSH configuration file write permissions",
        ));
    }
    Ok(())
}

fn trusted_owner(owner: u32, local: u32, source: Source<'_>) -> bool {
    owner == 0 || (matches!(source, Source::User(_)) && owner == local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
