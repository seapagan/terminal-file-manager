//! An explicit SSH endpoint carries no authentication material.
use std::{fmt, net::Ipv6Addr};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Endpoint {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let (user, address) = value.rsplit_once('@')?;
        if !valid_login(user, value) {
            return None;
        }
        let (host, suffix) = split_address(address)?;
        let port = if suffix.is_empty() {
            22
        } else {
            suffix
                .strip_prefix(':')?
                .parse()
                .ok()
                .filter(|port| *port > 0)?
        };
        Some(Self {
            user: user.into(),
            host: if host.contains(':') {
                host
            } else {
                host.to_ascii_lowercase()
            },
            port,
        })
    }

    pub(crate) fn address(&self) -> String {
        match (self.host.contains(':'), self.port) {
            (false, 22) => self.host.clone(),
            (true, 22) => format!("[{}]", self.host),
            (false, port) => format!("{}:{port}", self.host),
            (true, port) => format!("[{}]:{port}", self.host),
        }
    }
}

fn valid_login(user: &str, value: &str) -> bool {
    !user.is_empty()
        && user.len() <= 255
        && !user.contains([':', '/'])
        && value.len() <= 4096
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "{}@[{}]:{}", self.user, self.host, self.port)
        } else {
            write!(f, "{}@{}:{}", self.user, self.host, self.port)
        }
    }
}

pub(super) fn split_address(address: &str) -> Option<(String, &str)> {
    if let Some(bracketed) = address.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        if !suffix.is_empty() && !suffix.starts_with(':') {
            return None;
        }
        return Some((host.into(), suffix));
    }
    let boundary = address.find(':').unwrap_or(address.len());
    let (host, suffix) = address.split_at(boundary);
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return None;
    }
    Some((host.into(), suffix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_direct_endpoints() {
        for (input, expected) in [
            ("user@HOST", "user@host:22"),
            ("user@[0:0::1]:2222", "user@[0:0::1]:2222"),
            ("user@domain@host:22", "user@domain@host:22"),
        ] {
            assert_eq!(Endpoint::parse(input).unwrap().to_string(), expected);
        }
        for bad in [
            "host",
            "user@",
            "user@host:0",
            "user@host:65536",
            "user@::1",
            "user@[name]",
            "user@[::1]oops",
            "user@/path",
            "user@*.example.com",
            "user@server,other",
            "user@some host",
            "user:secret@host",
            "ssh://user@host",
        ] {
            assert!(Endpoint::parse(bad).is_none(), "{bad}");
        }
    }
}
