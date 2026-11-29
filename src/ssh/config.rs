//! Resolve direct connections from OpenSSH client configuration.
mod draft;
mod read;

use super::{dialog::Auth, endpoint::Endpoint, key_picker, trust};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Direct {
    pub endpoint: Endpoint,
    pub trust_name: String,
    pub files: trust::Files,
    pub require_known: bool,
    pub identities: Vec<PathBuf>,
    pub agent: bool,
}

pub(crate) struct Config {
    home: PathBuf,
    system: Option<PathBuf>,
    local_user: String,
}

impl Config {
    pub(crate) fn local(home: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        let local_user = nix::unistd::User::from_uid(nix::unistd::getuid())?
            .ok_or_else(|| invalid("Could not determine the local SSH user"))?
            .name;
        #[cfg(windows)]
        let local_user = std::env::var("USERNAME").map_err(io::Error::other)?;
        Ok(Self {
            home: home.into(),
            system: trust::system_directory(),
            local_user,
        })
    }

    fn read(&self, host: Option<&str>) -> io::Result<read::Reader<'_>> {
        self.read_with(host, false)
    }

    fn read_with(&self, host: Option<&str>, draft: bool) -> io::Result<read::Reader<'_>> {
        let mut reader = read::Reader::new(&self.home, host);
        reader.draft = draft;
        let user = self.home.join(".ssh");
        reader.file(&user.join("config"), &user)?;
        if let Some(system) = &self.system {
            reader.file(&system.join("ssh_config"), system)?;
        }
        Ok(reader)
    }

    pub(crate) fn aliases(&self) -> io::Result<Vec<String>> {
        Ok(self.read(None)?.aliases.into_iter().collect())
    }

    pub(crate) fn resolve(&self, alias: &str, auth: &Auth) -> io::Result<Direct> {
        let reader = self.read(Some(alias))?;
        let opts = reader.options;
        opts.check_auth(auth)?;
        if !reader.aliases.contains(alias) {
            return Err(invalid(
                "Unknown OpenSSH host alias. Choose a configured host or enter user@host[:port]",
            ));
        }
        let endpoint = self.endpoint(alias, &opts)?;
        self.connection(alias, endpoint, opts)
    }

    fn endpoint(&self, alias: &str, opts: &read::Options) -> io::Result<Endpoint> {
        let host = expand(
            opts.value("hostname").unwrap_or(alias),
            |token| match token {
                '%' => Some("%"),
                'h' => Some(alias),
                _ => None,
            },
        )?;
        if host.contains('@') {
            return Err(invalid("HostName must contain only a host address"));
        }
        let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host
        };
        let user = opts.value("user").unwrap_or(&self.local_user);
        let port = opts.value("port").unwrap_or("22");
        Endpoint::parse(&format!("{user}@{host}:{port}"))
            .ok_or_else(|| invalid("Invalid HostName, User or Port in SSH config"))
    }

    fn connection(
        &self,
        alias: &str,
        endpoint: Endpoint,
        opts: read::Options,
    ) -> io::Result<Direct> {
        let trust_name = opts.value("hostkeyalias").map_or_else(
            || trust::identity(&endpoint.host, endpoint.port),
            str::to_owned,
        );
        if trust_name.is_empty()
            || trust_name.contains(['*', '?', '!', ',', '|', '#', '%', '@'])
            || trust_name
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(invalid("Invalid HostKeyAlias in SSH config"));
        }
        let paths = |key, defaults: Vec<PathBuf>| -> io::Result<Vec<PathBuf>> {
            let Some(values) = opts.values(key) else {
                return Ok(defaults);
            };
            if values.iter().any(|value| value == "none") {
                return if values.len() == 1 {
                    Ok(Vec::new())
                } else {
                    Err(invalid("SSH file list must contain only 'none' or paths"))
                };
            }
            values
                .iter()
                .map(|path| self.path(path, alias, &endpoint, &trust_name))
                .collect()
        };
        let (user, global) = trust::file_defaults(&self.home, self.system.as_deref());
        let user = paths("userknownhostsfile", user)?;
        let global = paths("globalknownhostsfile", global)?;
        let identities = paths(
            "identityfile",
            ["id_rsa", "id_ecdsa", "id_ed25519"]
                .map(|name| self.home.join(".ssh").join(name))
                .into(),
        )?;
        if identities.len() > 16 {
            return Err(invalid("SSH config exceeds 16 identity files"));
        }
        let agent = opts.value("identitiesonly") != Some("yes")
            && opts.value("identityagent") != Some("none");
        Ok(Direct {
            endpoint,
            trust_name,
            identities,
            agent,
            files: trust::Files::new(user, global, opts.value("hashknownhosts") == Some("yes")),
            require_known: opts.value("stricthostkeychecking") == Some("yes"),
        })
    }

    fn path(
        &self,
        value: &str,
        alias: &str,
        endpoint: &Endpoint,
        trust: &str,
    ) -> io::Result<PathBuf> {
        if value.contains("${") || value.starts_with('~') && !value.starts_with("~/") {
            return Err(invalid("Unsupported SSH filename expansion"));
        }
        let port = endpoint.port.to_string();
        let value = expand(value, |token| match token {
            '%' => Some("%"),
            'h' => Some(&endpoint.host),
            'n' => Some(alias),
            'p' => Some(&port),
            'r' => Some(&endpoint.user),
            'u' => Some(&self.local_user),
            'd' => self.home.to_str(),
            'k' => Some(trust),
            _ => None,
        })?;
        let path = key_picker::expand(Path::new(&value), &self.home);
        if path.as_os_str().is_empty() {
            return Err(invalid("Empty SSH filename"));
        }
        Ok(self.home.join(path))
    }
}

fn expand<'a>(input: &str, token: impl Fn(char) -> Option<&'a str>) -> io::Result<String> {
    let mut result = String::new();
    let mut input = input.chars();
    while let Some(ch) = input.next() {
        if ch == '%' {
            result.push_str(
                input
                    .next()
                    .and_then(&token)
                    .ok_or_else(|| invalid("Unsupported SSH expansion token"))?,
            );
        } else {
            result.push(ch);
        }
    }
    Ok(result)
}

pub(super) fn alias_name(s: &str) -> bool {
    !s.contains(':') && !s.contains('@') && Endpoint::parse(&format!("user@{s}")).is_some()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
