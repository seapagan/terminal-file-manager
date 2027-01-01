//! Approved path identity is independent of display text and pane lifetime.
use std::{io, path::PathBuf, sync::Arc};

use crate::{app::Pane, ssh::endpoint::Endpoint, workers::Connection};

use super::{Options, plan::invalid};

/// Exact operand or destination. SFTP names retain their protocol bytes.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum OperationPath {
    Local(PathBuf),
    Sftp(SftpPath),
}

/// An absolute SFTP path in an authenticated namespace.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SftpPath {
    namespace: Arc<SftpNamespace>,
    raw: Vec<u8>,
}

#[derive(Debug, Eq, PartialEq, Hash)]
struct SftpNamespace {
    endpoint: Endpoint,
    identity: crate::ssh::FilesystemIdentity,
}

/// The approved strategy for an SFTP transfer or standalone mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SftpRoute {
    Download,
    Upload,
    SameEndpoint,
    SameEndpointStream,
    Relay,
    Standalone,
}

#[derive(Clone, Debug)]
pub(super) struct SftpPlan {
    pub source: Option<SftpPath>,
    pub destination: Option<SftpPath>,
    pub route: SftpRoute,
    pub options: Options,
}

/// A frozen plan paired with its authenticated connection owners until submission.
pub struct SftpApproval {
    pub(super) plan: super::Plan,
    pub(super) leases: Vec<Arc<Connection>>,
    pub(super) runtime: tokio::runtime::Handle,
}

impl SftpApproval {
    /// Inspect the approved plan without consulting the current panes.
    pub fn plan(&self) -> &super::Plan {
        &self.plan
    }
}

#[derive(Clone)]
pub(super) struct SftpLocation {
    pub path: SftpPath,
    pub lease: Arc<Connection>,
}

impl SftpLocation {
    pub fn capture(pane: &Pane, lease: Arc<Connection>) -> io::Result<Self> {
        let (endpoint, identity, raw) = pane.sftp_operation_location()?;
        if lease.filesystem_identity() != *identity || lease.endpoint().as_ref() != Some(endpoint) {
            return Err(invalid(
                "SSH listing does not belong to this authenticated session",
            ));
        }
        Ok(Self {
            path: SftpPath::new(endpoint.clone(), identity.clone(), raw)?,
            lease,
        })
    }
}

impl From<PathBuf> for OperationPath {
    fn from(path: PathBuf) -> Self {
        Self::Local(path)
    }
}

impl OperationPath {
    /// Access native paths only across native execution and recovery boundaries.
    pub fn as_local(&self) -> Option<&std::path::Path> {
        match self {
            Self::Local(path) => Some(path),
            Self::Sftp(_) => None,
        }
    }

    pub(super) fn source_key(&self) -> (Option<&std::path::Path>, Option<&[u8]>) {
        match self {
            Self::Local(path) => (Some(path), None),
            Self::Sftp(path) => (None, Some(path.as_bytes())),
        }
    }
}

impl std::fmt::Display for OperationPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(path) => path.display().fmt(f),
            Self::Sftp(path) => path.fmt(f),
        }
    }
}

impl std::fmt::Display for SftpPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::path_copy::sftp_url(
            &self.raw,
            &self.namespace.endpoint,
        ))
    }
}

impl SftpPath {
    pub(crate) fn new(
        endpoint: Endpoint,
        identity: crate::ssh::FilesystemIdentity,
        raw: &[u8],
    ) -> io::Result<Self> {
        if raw != b"/"
            && (!raw.starts_with(b"/")
                || !raw[1..].split(|byte| *byte == b'/').all(valid_component))
        {
            return Err(invalid(
                "SFTP operation requires an absolute path with valid components",
            ));
        }
        Ok(Self {
            namespace: Arc::new(SftpNamespace { endpoint, identity }),
            raw: raw.into(),
        })
    }

    pub(crate) fn is_child_of(&self, pane: &Pane) -> bool {
        pane.sftp_creation_location()
            .is_some_and(|(endpoint, identity, directory)| {
                endpoint == &self.namespace.endpoint
                    && identity == &self.namespace.identity
                    && crate::navigation::remote_parent(&self.raw) == Some(directory)
            })
    }

    pub(crate) fn same_endpoint(&self, other: &Self) -> bool {
        self.namespace == other.namespace
    }

    pub(crate) fn relay_unavailable(&self, other: &Self) -> Option<&'static str> {
        // Different logins can see the same entry under unrelated absolute paths.
        (!self.same_endpoint(other) && self.shares_service(other)).then_some(
            "Cannot relay between different logins on the same SSH service. Make a local copy first, then upload it.",
        )
    }

    pub(crate) fn validate_name(name: &[u8]) -> io::Result<()> {
        if !valid_component(name) || name.contains(&b'/') {
            return Err(invalid("Invalid SFTP operation filename"));
        }
        Ok(())
    }

    pub(super) fn child(&self, name: &[u8]) -> io::Result<Self> {
        Self::validate_name(name)?;
        let mut path = self.clone();
        if path.raw != b"/" {
            path.raw.push(b'/');
        }
        path.raw.extend_from_slice(name);
        Ok(path)
    }

    pub(super) fn parent(&self) -> Option<Self> {
        if self.raw == b"/" {
            return None;
        }
        let mut path = self.clone();
        let separator = path.raw.iter().rposition(|&byte| byte == b'/')?;
        path.raw.truncate(separator.max(1));
        Some(path)
    }

    pub(crate) fn filename(&self) -> &[u8] {
        self.raw
            .rsplit(|&byte| byte == b'/')
            .next()
            .unwrap_or_default()
    }

    pub(super) fn listed_child(&self, entry: &crate::fs::remote::RemoteEntry) -> io::Result<Self> {
        let path = self.child(entry.name.as_bytes())?;
        if path.raw != entry.path.as_bytes() {
            return Err(invalid("SFTP operand is outside the approved directory"));
        }
        Ok(path)
    }

    pub(super) fn matches_connection(&self, connection: &Connection) -> bool {
        !connection.is_closed()
            && connection.endpoint().as_ref() == Some(&self.namespace.endpoint)
            && connection.filesystem_identity() == self.namespace.identity
    }

    pub(super) fn raw_sibling(&self, raw: &[u8]) -> io::Result<Self> {
        let directory = |path: &[u8]| path.iter().rposition(|&byte| byte == b'/').unwrap_or(0);
        let end = directory(self.as_bytes());
        if raw.len() <= end + 1
            || raw == self.as_bytes()
            || directory(raw) != end
            || raw[..end] != self.raw[..end]
        {
            return Err(invalid(
                "SFTP recovery stage is outside the approved destination directory",
            ));
        }
        Self::new(
            self.namespace.endpoint.clone(),
            self.namespace.identity.clone(),
            raw,
        )
    }

    pub(super) fn host_fingerprint(&self) -> &russh::keys::ssh_key::Fingerprint {
        &self.namespace.identity.host_key
    }

    pub(super) fn identity_summary(&self) -> String {
        use crate::ssh::Authentication;
        let authentication = match &self.namespace.identity.authentication {
            Authentication::Password => "password".into(),
            Authentication::Key(key) => format!("key {key}"),
            Authentication::Interactive => "keyboard-interactive".into(),
            Authentication::KeyMfa(key) => format!("key {key} with MFA"),
            Authentication::PasswordMfa => "password with MFA".into(),
        };
        format!("host key {}, {authentication}", self.host_fingerprint())
    }

    /// Exact protocol bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }

    pub(super) fn depth(&self) -> usize {
        components(&self.raw).count()
    }

    pub(super) fn strict_ancestor_of(&self, other: &Self) -> bool {
        self.same_endpoint(other) && self.depth() < other.depth() && self.overlaps(other)
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        // Compare paths only when the verified service address agrees. Credentials
        // can differ while the server exposes the same storage.
        self.shares_service(other)
            && components(&self.raw)
                .zip(components(&other.raw))
                .all(|(a, b)| a == b)
    }

    pub(super) fn component_order(&self, other: &Self) -> std::cmp::Ordering {
        components(&self.raw).cmp(components(&other.raw))
    }

    pub(super) fn shares_service(&self, other: &Self) -> bool {
        self.namespace.endpoint.port == other.namespace.endpoint.port
            && self.namespace.identity.host_key == other.namespace.identity.host_key
            && same_host(
                &self.namespace.endpoint.host,
                &other.namespace.endpoint.host,
            )
    }
}

fn same_host(a: &str, b: &str) -> bool {
    use std::net::Ipv6Addr;

    a.eq_ignore_ascii_case(b)
        || a.parse::<Ipv6Addr>()
            .is_ok_and(|a| b.parse::<Ipv6Addr>().is_ok_and(|b| a == b))
}

fn components(raw: &[u8]) -> impl Iterator<Item = &[u8]> {
    raw[1..]
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
}

fn valid_component(part: &[u8]) -> bool {
    !part.is_empty() && part != b"." && part != b".." && !part.contains(&0)
}

impl SftpPlan {
    pub fn capture(
        source: Option<&SftpLocation>,
        destination: Option<&SftpLocation>,
        route: SftpRoute,
        options: Options,
    ) -> io::Result<Self> {
        let approved = match (source, destination, route) {
            (Some(_), None, SftpRoute::Download) | (None, Some(_), SftpRoute::Upload) => true,
            (Some(a), Some(b), SftpRoute::SameEndpoint | SftpRoute::SameEndpointStream) => {
                a.path.same_endpoint(&b.path) && Arc::ptr_eq(&a.lease, &b.lease)
            }
            (Some(a), Some(b), SftpRoute::Relay) => {
                !a.path.same_endpoint(&b.path) && !Arc::ptr_eq(&a.lease, &b.lease)
            }
            _ => false,
        };
        if !approved {
            return Err(invalid(
                "Approved SFTP route does not match the selected panes",
            ));
        }
        Ok(Self {
            source: source.map(|location| location.path.clone()),
            destination: destination.map(|location| location.path.clone()),
            route,
            options,
        })
    }
}

pub(super) fn capture_sftp_operands(pane: &Pane) -> io::Result<Vec<crate::fs::Entry>> {
    if pane.pending.is_some() || pane.error.is_some() {
        return Err(invalid(
            "Wait for a successful SFTP listing before approving an operation",
        ));
    }
    if pane.ignore == crate::app::IgnoreMode::Hide
        && pane.entries.iter().any(|entry| entry.ignored.is_none())
    {
        return Err(invalid(
            "Ignore scope unresolved; refresh before approving an operation",
        ));
    }
    let mut operands: Vec<_> = pane
        .visible
        .iter()
        .map(|&index| &pane.entries[index])
        .filter(|entry| pane.marked(entry))
        .collect();
    if operands.is_empty() {
        operands.extend(pane.current());
    }
    if operands.is_empty() {
        return Err(invalid("No eligible SFTP operands"));
    }
    Ok(operands.into_iter().cloned().collect())
}

pub(super) fn capture_location(
    pool: &crate::workers::Pool,
    id: usize,
    pane: &Pane,
) -> io::Result<Option<SftpLocation>> {
    if !pane.is_remote() {
        return Ok(None);
    }
    let lease = pool
        .operation_lease(id)
        .ok_or_else(|| invalid("SSH connection is unavailable"))?;
    SftpLocation::capture(pane, lease).map(Some)
}

pub(super) fn download_target(
    parent: &std::path::Path,
    entry: &crate::fs::remote::RemoteEntry,
) -> io::Result<PathBuf> {
    let raw = entry.name.as_bytes();
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(raw)
    };
    #[cfg(windows)]
    let name = std::ffi::OsStr::new(
        std::str::from_utf8(raw).map_err(|_| invalid("SFTP filename is not Unicode"))?,
    );
    if super::plan::file_name_error(name).is_some() {
        return Err(invalid(
            "SFTP filename cannot be represented at the local destination",
        ));
    }
    Ok(parent.join(name))
}

pub(super) fn protocol_name(entry: &crate::fs::Entry) -> io::Result<&[u8]> {
    if let Some(remote) = &entry.remote {
        return Ok(remote.name.as_bytes());
    }
    native_protocol_name(&entry.name)
}

pub(super) fn native_protocol_name(name: &std::ffi::OsStr) -> io::Result<&[u8]> {
    #[cfg(unix)]
    return Ok(name.as_encoded_bytes());
    #[cfg(windows)]
    name.to_str()
        .map(str::as_bytes)
        .ok_or_else(|| invalid("Native filename is not Unicode"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Entry;
    use russh_sftp::protocol::FileAttributes;

    fn path(raw: &[u8]) -> io::Result<SftpPath> {
        SftpPath::new(
            Endpoint::parse("person@[::1]:2200").unwrap(),
            crate::ssh::FilesystemIdentity {
                host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
                authentication: crate::ssh::Authentication::Password,
            },
            raw,
        )
    }

    #[test]
    fn remote_components_preserve_identity_and_reject_namespace_escape() {
        let root = path(b"/").unwrap();
        let directory = root.child(b"parent").unwrap();
        let leaf = directory.child(b"child%\xff").unwrap();
        assert!(root.parent().is_none());
        assert_eq!(directory.parent(), Some(root.clone()));
        assert_eq!(leaf.parent(), Some(directory.clone()));
        assert_eq!(leaf.filename(), b"child%\xff");
        assert_eq!(
            OperationPath::Sftp(leaf.clone()).to_string(),
            "sftp://person@[::1]:2200/parent/child%25%FF",
        );
        for invalid in [
            b"relative".as_slice(),
            b"/parent//child",
            b"/../child",
            b"/x/.",
            b"/a\0b",
        ] {
            assert_eq!(
                path(invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        for invalid in [
            b"".as_slice(),
            b".",
            b"..",
            b"nested/item",
            b"embedded\0nul",
        ] {
            assert_eq!(
                directory.child(invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn listing_and_recovery_paths_must_remain_in_the_approved_directory() {
        let root = path(b"/approved").unwrap();
        let child = root.child(b"item").unwrap();
        let entry = |raw: &[u8]| {
            Entry::from_sftp_metadata(
                raw.into(),
                b"item".as_slice().into(),
                FileAttributes::default(),
                0,
            )
        };
        assert_eq!(
            root.listed_child(entry(child.as_bytes()).remote.as_ref().unwrap())
                .unwrap(),
            child
        );
        let outside = entry(b"/other/item");
        assert!(root.listed_child(outside.remote.as_ref().unwrap()).is_err());
        let stage = child.raw_sibling(b"/approved/.tfm-stage-\xff").unwrap();
        assert_eq!(stage.parent(), Some(root));
        let top = path(b"/item").unwrap();
        assert!(top.raw_sibling(b"/").is_err());
        assert_eq!(
            top.raw_sibling(b"/.stage").unwrap(),
            path(b"/.stage").unwrap()
        );
        for invalid in [
            child.as_bytes(),
            b"/outside/.tfm-stage-1",
            b"/approved/sub/.tfm-stage-2",
        ] {
            assert!(child.raw_sibling(invalid).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn representable_unix_download_names_preserve_the_protocol_bytes() {
        let name = b"name-';\xff".as_slice();
        let entry = Entry::from_sftp_metadata(
            [b"/source/".as_slice(), name].concat().into(),
            name.into(),
            FileAttributes::default(),
            0,
        );
        let target = download_target(
            std::path::Path::new("/destination"),
            entry.remote.as_ref().unwrap(),
        )
        .unwrap();
        assert_eq!(
            native_protocol_name(target.file_name().unwrap()).unwrap(),
            name
        );
        assert_eq!(protocol_name(&entry).unwrap(), name);
    }

    #[test]
    fn malformed_download_names_cannot_change_the_native_destination_directory() {
        let malformed = Entry::from_sftp_metadata(
            b"/source/subdir/file".as_slice().into(),
            b"subdir/file".as_slice().into(),
            FileAttributes::default(),
            0,
        );
        let error = download_target(
            std::path::Path::new("destination"),
            malformed.remote.as_ref().unwrap(),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("cannot be represented"));
    }

    #[cfg(windows)]
    #[test]
    fn unsafe_windows_names_are_refused_without_rewriting_the_operand() {
        for name in [
            b"raw-\xff".as_slice(),
            b"stream:part",
            b"CON.txt",
            b"trailing.",
        ] {
            let entry = Entry::from_sftp_metadata(
                [b"/source/".as_slice(), name].concat().into(),
                name.into(),
                FileAttributes::default(),
                0,
            );
            let raw = entry.remote.as_ref().unwrap();
            assert!(download_target(std::path::Path::new("C:\\destination"), raw).is_err());
            assert_eq!(raw.name.as_bytes(), name);
        }
    }
}
