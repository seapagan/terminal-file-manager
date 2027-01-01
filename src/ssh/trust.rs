//! Host trust for explicit endpoints. SSH negotiation remains in russh.
mod remember;
use super::files;
use std::{
    io,
    path::{Path, PathBuf},
};

use russh::keys::{
    PublicKey,
    ssh_key::known_hosts::{Entry, HostPatterns, Marker},
};

// Shared by all configured trust sources. This accommodates over 100,000
// ordinary Ed25519 host entries while bounding one verification's working set.
const KNOWN_HOSTS_BYTES: usize = 16 * 1024 * 1024;
const LIMIT_MESSAGE: &str = "SSH known-hosts files exceed 16 MiB";

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(super) enum Verdict {
    Known,
    Unknown,
    Changed,
    Revoked,
    CertificateAuthority,
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Files {
    user: Option<PathBuf>,
    hash: bool,
    paths: Vec<PathBuf>,
}

impl Files {
    pub(crate) fn for_home(home: &Path) -> Self {
        let (user, global) = file_defaults(home, system_directory().as_deref());
        Self::new(user, global, false)
    }

    pub(crate) fn new(user: Vec<PathBuf>, global: Vec<PathBuf>, hash: bool) -> Self {
        Self {
            hash,
            // A null first source opts out of remembering. Keep reading any
            // other configured files without promoting one to be the writer.
            user: user.first().filter(|path| !is_null_source(path)).cloned(),
            paths: user
                .into_iter()
                .chain(global)
                .filter(|path| !is_null_source(path))
                .collect(),
        }
    }

    pub(crate) async fn trusts(&self, identity: &str, key: &PublicKey) -> bool {
        let (files, identity, key) = (self.clone(), identity.to_owned(), key.clone());
        files::blocking(move || files.load(&identity).map(|records| records.verify(&key)))
            .await
            .is_ok_and(|verdict| verdict == Verdict::Known)
    }

    pub(super) fn load(&self, identity: &str) -> io::Result<Records> {
        self.read_budget(identity).map(|(records, _)| records)
    }

    fn read_budget(&self, identity: &str) -> io::Result<(Records, Budget)> {
        let mut result = Records::default();
        let mut remaining = KNOWN_HOSTS_BYTES;
        let mut first_bytes = None;
        for (index, path) in self.paths.iter().enumerate() {
            let size = result
                .read(path, identity, &mut remaining)
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!(
                            "Could not verify SSH host using {}: {error}",
                            path.display()
                        ),
                    )
                })?;
            if index == 0 {
                first_bytes = size;
            }
        }
        Ok((
            result,
            Budget {
                remaining,
                first_bytes,
            },
        ))
    }
}

pub(super) fn is_null_source(path: &Path) -> bool {
    let spelling = path.as_os_str().as_encoded_bytes();
    spelling == b"/dev/null"
        || cfg!(windows)
            && [b"NUL".as_slice(), b"NUL:", br"\\.\NUL"]
                .iter()
                .any(|name| spelling.eq_ignore_ascii_case(name))
}

struct Budget {
    remaining: usize,
    first_bytes: Option<u64>,
}

pub(super) fn system_directory() -> Option<PathBuf> {
    #[cfg(unix)]
    return Some(PathBuf::from("/etc/ssh"));
    #[cfg(windows)]
    std::env::var_os("ProgramData").map(|root| PathBuf::from(root).join("ssh"))
}

pub(super) fn file_defaults(home: &Path, system: Option<&Path>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let ssh = home.join(".ssh");
    let user = ["known_hosts", "known_hosts2"]
        .map(|name| ssh.join(name))
        .into();
    let global = system.map_or_else(Vec::new, |root| {
        ["ssh_known_hosts", "ssh_known_hosts2"]
            .map(|name| root.join(name))
            .into()
    });
    (user, global)
}

pub(crate) fn identity(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

#[derive(Default)]
pub(super) struct Records {
    keys: Vec<PublicKey>,
    revoked: Vec<PublicKey>,
    ca: bool,
}

impl Records {
    pub(super) fn keys(&self) -> &[PublicKey] {
        &self.keys
    }

    pub(super) fn verify(&self, key: &PublicKey) -> Verdict {
        if self
            .revoked
            .iter()
            .any(|recorded| recorded.key_data() == key.key_data())
        {
            return Verdict::Revoked;
        }
        if self
            .keys
            .iter()
            .any(|recorded| recorded.key_data() == key.key_data())
        {
            Verdict::Known
        } else if !self.keys.is_empty() {
            Verdict::Changed
        } else if self.ca {
            Verdict::CertificateAuthority
        } else {
            Verdict::Unknown
        }
    }

    fn read(
        &mut self,
        path: &Path,
        identity: &str,
        remaining: &mut usize,
    ) -> io::Result<Option<u64>> {
        let Some(file) = files::regular(path)? else {
            return Ok(None);
        };
        let data = files::bytes(file, *remaining, LIMIT_MESSAGE)?;
        *remaining -= data.len();
        for (index, line) in data.split(|&byte| byte == b'\n').enumerate() {
            if let Some(entry) = entry_for(line, identity)
                .map_err(|error| io::Error::other(format!("line {}: {error}", index + 1)))?
            {
                self.insert(entry);
            }
        }
        Ok(Some(data.len() as u64))
    }

    fn insert(&mut self, entry: Entry) {
        match entry.marker() {
            Some(Marker::Revoked) => self.revoked.push(entry.into()),
            Some(Marker::CertAuthority) => self.ca = true,
            None => self.keys.push(entry.into()),
        }
    }
}

fn entry_for(line: &[u8], identity: &str) -> Result<Option<Entry>, String> {
    let mut words = line
        .split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty());
    let Some(first) = words.next().filter(|word| !word.starts_with(b"#")) else {
        return Ok(None);
    };
    let marker = first.starts_with(b"@").then_some(first);
    let hosts = if marker.is_some() {
        words.next().ok_or("missing host pattern")?
    } else {
        first
    };
    let patterns = parse_patterns(std::str::from_utf8(hosts).map_err(|_| "invalid host pattern")?)?;
    if !matches(&patterns, identity) {
        return Ok(None);
    }
    // ssh-key needs text for the applicable record, excluding its optional comment.
    marker
        .into_iter()
        .chain([hosts])
        .chain(words.take(2))
        .map(std::str::from_utf8)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("invalid host key entry: {error}"))?
        .join(" ")
        .parse()
        .map(Some)
        .map_err(|error| format!("invalid host key entry: {error}"))
}

fn parse_patterns(hosts: &str) -> Result<HostPatterns, String> {
    let patterns = hosts
        .parse()
        .map_err(|error| format!("invalid host pattern: {error}"))?;
    // The dependency can decode a short digest into the beginning of its
    // fixed-size array. Require the complete canonical OpenSSH hash token.
    if hosts.starts_with('|') && !valid_host_hash(&patterns, hosts) {
        return Err("invalid hashed host pattern".into());
    }
    Ok(patterns)
}

fn valid_host_hash(patterns: &HostPatterns, hosts: &str) -> bool {
    matches!(patterns, HostPatterns::HashedName { salt, .. } if salt.len() == 20)
        && patterns.to_string() == hosts
}

fn matches(patterns: &HostPatterns, identity: &str) -> bool {
    match patterns {
        HostPatterns::HashedName { salt, hash } => {
            // HMAC-SHA1 is the OpenSSH known_hosts format, independent of SSH signatures.
            let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, salt);
            ring::hmac::verify(&key, identity.as_bytes(), hash).is_ok()
        }
        HostPatterns::Patterns(patterns) => {
            let mut positive = false;
            for pattern in patterns {
                if let Some(negative) = pattern.strip_prefix('!') {
                    if wildcard(negative.as_bytes(), identity.as_bytes()) {
                        return false;
                    }
                } else {
                    positive |= wildcard(pattern.as_bytes(), identity.as_bytes());
                }
            }
            positive
        }
    }
}

// In OpenSSH's host patterns only '*' and '?' are special.
pub(super) fn wildcard(pattern: &[u8], host: &[u8]) -> bool {
    wildcard_case(pattern, host, false)
}

pub(super) fn wildcard_case(mut pattern: &[u8], mut host: &[u8], case_sensitive: bool) -> bool {
    let equal = |left: u8, right: u8| {
        if case_sensitive {
            left == right
        } else {
            left.eq_ignore_ascii_case(&right)
        }
    };
    let mut retry = None;
    while let Some((&next, rest)) = host.split_first() {
        match pattern.split_first() {
            Some((b'*', tail)) => {
                retry = Some((tail, host));
                pattern = tail;
            }
            Some((&literal, tail)) if literal == b'?' || equal(literal, next) => {
                pattern = tail;
                host = rest;
            }
            _ => {
                let Some((tail, remaining)) = retry else {
                    return false;
                };
                let Some((_, rest)) = remaining.split_first() else {
                    return false;
                };
                retry = Some((tail, rest));
                pattern = tail;
                host = rest;
            }
        }
    }
    pattern.iter().all(|byte| *byte == b'*')
}

pub(super) fn refusal(verdict: Verdict, identity: &str) -> io::Error {
    let reason = match verdict {
        Verdict::Changed => {
            "SSH host key changed. Verify the replacement with the server administrator"
        }
        Verdict::Revoked => "SSH host key is revoked",
        Verdict::CertificateAuthority => "SSH host certificate trust is unsupported",
        _ => "SSH host key could not be verified",
    };
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{reason} ({identity})"),
    )
}

pub(crate) enum Verified {
    Known(Box<super::Session>),
    FirstUse(PublicKey),
}

pub(crate) async fn negotiate(
    direct: &super::config::Direct,
    via: Option<&super::Session>,
) -> io::Result<Verified> {
    let name = &direct.trust_name;
    let lookup = name.clone();
    let files = direct.files.clone();
    let records = files::blocking(move || files.load(&lookup)).await?;
    let observation = std::sync::Arc::new(std::sync::OnceLock::new());
    let check = super::PinnedHost::known(records, observation.clone(), direct.key_policy.clone());
    match super::Session::negotiate(
        &direct.endpoint.host,
        direct.endpoint.port,
        check,
        &direct.preferred,
        via,
        direct.key_policy.clone(),
    )
    .await
    {
        Ok(session) => Ok(Verified::Known(Box::new(with_endpoint_order(
            session, direct,
        )))),
        Err(error) => match observation.get() {
            Some(super::HostObservation::FirstUse(key)) => Ok(Verified::FirstUse(key.clone())),
            Some(super::HostObservation::Refused(verdict)) => Err(refusal(*verdict, name)),
            Some(super::HostObservation::Prohibited) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SSH host key does not satisfy RequiredRSASize",
            )),
            _ => Err(error),
        },
    }
}

pub(crate) async fn confirmed(
    direct: &super::config::Direct,
    key: PublicKey,
    remember: bool,
    via: Option<&super::Session>,
) -> io::Result<super::Session> {
    if !direct.key_policy.permits_host_key(&key) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH host key does not satisfy RequiredRSASize",
        ));
    }
    let files = direct.files.clone();
    let expected = key.clone();
    let name = direct.trust_name.clone();
    files::blocking(move || files.confirm(&name, &expected, remember)).await?;
    // Reconnect using the exact key displayed to the user.
    super::Session::negotiate(
        &direct.endpoint.host,
        direct.endpoint.port,
        super::PinnedHost::pinned(key),
        &direct.preferred,
        via,
        direct.key_policy.clone(),
    )
    .await
    .map(|session| with_endpoint_order(session, direct))
}

fn with_endpoint_order(
    mut session: super::Session,
    direct: &super::config::Direct,
) -> super::Session {
    session.symlink_order = direct
        .symlink_order
        .as_deref()
        .and_then(super::SymlinkOrder::from_config);
    session
}

#[cfg(test)]
mod tests;
