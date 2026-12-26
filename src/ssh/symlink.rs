use super::Session;
use std::{collections::HashMap, io};

const ORDER_EXTENSION: &str = "symlink-order@rjk.greenend.org.uk";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ssh) enum SymlinkOrder {
    LinkFirst,
    TargetFirst,
}

impl SymlinkOrder {
    pub(super) fn from_config(value: &str) -> Option<Self> {
        match value {
            "link-first" => Some(Self::LinkFirst),
            "target-first" => Some(Self::TargetFirst),
            _ => None,
        }
    }
}

impl Session {
    pub(in crate::ssh) fn symlink_order(
        &self,
        extensions: &HashMap<String, String>,
    ) -> io::Result<SymlinkOrder> {
        if self.authentication.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SFTP symlink creation requires an authenticated SSH session",
            ));
        }
        select_order(
            extensions,
            self.symlink_order,
            self.server_software.get().and_then(Option::as_deref),
        )
    }
}

fn select_order(
    extensions: &HashMap<String, String>,
    override_order: Option<SymlinkOrder>,
    software: Option<&str>,
) -> io::Result<SymlinkOrder> {
    let advertised = match extensions.get(ORDER_EXTENSION).map(String::as_str) {
        Some("linkpath-targetpath") => Some(SymlinkOrder::LinkFirst),
        Some("targetpath-linkpath") => Some(SymlinkOrder::TargetFirst),
        _ => None,
    };
    advertised
        .or(override_order)
        .or_else(|| known_order(software?))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "SFTP symlink operand order is unknown. Set SFTPSymlinkOrder for this SSH host",
            )
        })
}

pub(super) fn software(identification: &str) -> Option<&str> {
    let identification = identification
        .strip_prefix("SSH-2.0-")
        .or_else(|| identification.strip_prefix("SSH-1.99-"))?;
    Some(
        identification
            .split_once(' ')
            .map_or(identification, |(software, _)| software),
    )
}

fn known_order(software: &str) -> Option<SymlinkOrder> {
    // ProFTPD identifies its subsystem-capable server as mod_sftp.
    if software == "mod_sftp"
        || software
            .strip_prefix("mod_sftp/")
            .is_some_and(version_token)
        || win32_openssh(software)
    {
        return Some(SymlinkOrder::TargetFirst);
    }
    let (name, version) = software.split_once('_')?;
    if !version_token(version) {
        return None;
    }
    match name {
        "OpenSSH" | "paramiko" => Some(SymlinkOrder::TargetFirst),
        // AsyncSSH uses draft order for TFM's russh identification.
        "AsyncSSH" => Some(SymlinkOrder::LinkFirst),
        _ => None,
    }
}

pub(super) fn win32_openssh(software: &str) -> bool {
    software
        .strip_prefix("OpenSSH_for_Windows_")
        .is_some_and(version_token)
}

fn version_token(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_extension_overrides_endpoint_and_authenticated_software() {
        let host = software("SSH-2.0-OpenSSH_9.9p2");
        let mut extensions =
            HashMap::from([(ORDER_EXTENSION.into(), "linkpath-targetpath".into())]);
        assert_eq!(
            select_order(&extensions, Some(SymlinkOrder::TargetFirst), host).unwrap(),
            SymlinkOrder::LinkFirst
        );
        extensions.insert(ORDER_EXTENSION.into(), "targetpath-linkpath".into());
        assert_eq!(
            select_order(&extensions, Some(SymlinkOrder::LinkFirst), None).unwrap(),
            SymlinkOrder::TargetFirst
        );
        extensions.insert(ORDER_EXTENSION.into(), "targetpath-linkpath ".into());
        assert_eq!(
            select_order(&extensions, Some(SymlinkOrder::LinkFirst), host).unwrap(),
            SymlinkOrder::LinkFirst
        );
        assert_eq!(
            select_order(&extensions, None, host).unwrap(),
            SymlinkOrder::TargetFirst
        );
    }

    #[test]
    fn recognises_only_evidenced_software_identification_tokens() {
        for (id, order) in [
            ("SSH-2.0-OpenSSH_9.9p2 Debian-1", SymlinkOrder::TargetFirst),
            (
                "SSH-2.0-OpenSSH_for_Windows_10.6",
                SymlinkOrder::TargetFirst,
            ),
            ("SSH-2.0-mod_sftp/1.0.0", SymlinkOrder::TargetFirst),
            ("SSH-1.99-mod_sftp", SymlinkOrder::TargetFirst),
            ("SSH-2.0-paramiko_4.0.0", SymlinkOrder::TargetFirst),
            ("SSH-2.0-AsyncSSH_2.24.2", SymlinkOrder::LinkFirst),
        ] {
            assert_eq!(
                select_order(&HashMap::new(), None, software(id)).unwrap(),
                order,
                "{id}"
            );
        }
        for id in [
            "SSH-2.0-unknown OpenSSH_9.9p2",
            "SSH-2.0-NotOpenSSH_9.9p2",
            "SSH-2.0-OpenSSH_",
            "SSH-2.0-OpenSSH_for_Windows_extra_10.6",
            "SSH-2.0-mod_sftp/",
            "SSH-2.0-mod_sftp/fake1.0.0",
            "SSH-2.0-mod_sftp-impostor",
            "SSH-2.0-ProFTPD",
            "SSH-2.0-SFTPGo_2.8.0",
            "SSH-2.0-AsyncSSH_2.24.2\t",
        ] {
            assert_eq!(
                select_order(&HashMap::new(), None, software(id))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::Unsupported,
                "{id}"
            );
        }
    }

    #[test]
    fn similarly_named_extension_does_not_qualify_unknown_software() {
        let extensions = HashMap::from([
            (
                "SYMLINK-ORDER@rjk.greenend.org.uk".into(),
                "linkpath-targetpath".into(),
            ),
            (
                "link-order@rjk.greenend.org.uk".into(),
                "targetpath-linkpath".into(),
            ),
        ]);
        assert_eq!(
            select_order(&extensions, None, None).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
