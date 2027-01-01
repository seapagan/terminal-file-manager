//! Resolve SSH connections from OpenSSH client configuration.
mod algorithms;
mod draft;
pub(crate) use draft::Draft;
mod keys;
pub(crate) use keys::KeyPolicy;
mod read;
mod route;
pub(crate) use route::Route;

use super::{
    dialog::{Auth, Method},
    endpoint::Endpoint,
    key_picker, trust,
};
use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(crate) struct Direct {
    pub endpoint: Endpoint,
    pub jump: bool,
    pub trust_name: String,
    pub files: trust::Files,
    pub require_known: bool,
    pub identities: Option<Vec<PathBuf>>,
    pub agent: bool,
    pub identities_only: bool,
    pub auth_policy: AuthPolicy,
    pub key_policy: KeyPolicy,
    pub preferred: russh::Preferred,
    pub symlink_order: Option<String>,
}

impl Direct {
    pub(crate) fn description(&self) -> String {
        if self.jump {
            format!("Jump host {}", self.endpoint)
        } else {
            self.endpoint.to_string()
        }
    }

    pub(crate) fn agent_identities(&self, home: &Path) -> Option<Cow<'_, [PathBuf]>> {
        self.identities_only.then(|| {
            self.identities
                .as_deref()
                .map_or_else(|| Cow::Owned(default_identities(home)), Cow::Borrowed)
        })
    }

    pub(crate) fn compatible(&self, other: &Self) -> bool {
        (
            &self.endpoint,
            &self.trust_name,
            &self.files,
            self.require_known,
            &self.identities,
            self.agent,
            self.identities_only,
            &self.auth_policy,
            &self.key_policy,
        ) == (
            &other.endpoint,
            &other.trust_name,
            &other.files,
            other.require_known,
            &other.identities,
            other.agent,
            other.identities_only,
            &other.auth_policy,
            &other.key_policy,
        ) && transport(&self.preferred) == transport(&other.preferred)
            && self.symlink_order == other.symlink_order
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AuthPolicy(pub Vec<Method>);

impl Default for AuthPolicy {
    fn default() -> Self {
        Self(vec![Method::Key, Method::Interactive, Method::Password])
    }
}

impl AuthPolicy {
    pub fn permits(&self, method: Method) -> bool {
        match method {
            Method::Automatic => !self.0.is_empty(),
            Method::Agent => self.0.contains(&Method::Key),
            method => self.0.contains(&method),
        }
    }
}

fn transport(preferred: &russh::Preferred) -> impl Eq + use<'_> {
    (
        &preferred.kex,
        &preferred.key,
        &preferred.host_key_certificates,
        &preferred.cipher,
        &preferred.mac,
        &preferred.compression,
    )
}

pub(crate) struct Config {
    home: PathBuf,
    cwd: PathBuf,
    system: Option<PathBuf>,
    vendor: Option<PathBuf>,
    local_user: String,
    allow_group_writable_config: bool,
}

#[derive(Debug)]
pub(crate) struct HostDiscovery {
    pub aliases: Vec<String>,
    pub skipped_includes: Option<(usize, io::Error)>,
}

impl Config {
    pub(crate) fn local(home: &Path, allow_group_writable_config: bool) -> io::Result<Self> {
        #[cfg(unix)]
        let local_user = nix::unistd::User::from_uid(nix::unistd::getuid())?
            .ok_or_else(|| invalid("Could not determine the local SSH user"))?
            .name;
        #[cfg(windows)]
        let local_user = std::env::var("USERNAME").map_err(io::Error::other)?;
        Ok(Self {
            home: home.into(),
            cwd: std::env::current_dir()?,
            system: trust::system_directory(),
            vendor: cfg!(target_os = "linux").then(|| PathBuf::from("/usr/etc/ssh")),
            local_user,
            allow_group_writable_config,
        })
    }

    fn read(&self, host: Option<&str>) -> io::Result<read::Reader<'_>> {
        self.read_with(host, false)
    }

    fn read_with(&self, host: Option<&str>, draft: bool) -> io::Result<read::Reader<'_>> {
        self.read_routed(host, draft, false, (None, None))
    }

    fn read_routed(
        &self,
        host: Option<&str>,
        draft: bool,
        routed: bool,
        overrides: (Option<&str>, Option<&str>),
    ) -> io::Result<read::Reader<'_>> {
        let mut reader = read::Reader::new(
            &self.home,
            &self.local_user,
            host,
            overrides,
            self.allow_group_writable_config,
        );
        reader.draft = draft;
        if routed {
            reader.options.suppress_nested_routing();
        }
        let system = self.selected_system_config()?;
        self.read_files(&mut reader, system)?;
        if reader.begin_final_pass()? {
            self.read_files(&mut reader, system)?;
        }
        Ok(reader)
    }

    fn selected_system_config(&self) -> io::Result<Option<&Path>> {
        let system = self.system.as_deref();
        let (Some(system), Some(vendor)) = (system, self.vendor.as_deref()) else {
            return Ok(system);
        };
        match system.join("ssh_config").symlink_metadata() {
            Ok(_) => Ok(Some(system)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(vendor)),
            Err(error) => Err(error),
        }
    }

    fn read_files(&self, reader: &mut read::Reader<'_>, system: Option<&Path>) -> io::Result<()> {
        let user = self.home.join(".ssh");
        reader.file(&user.join("config"), read::Source::User(&user), false)?;
        if let Some(system) = system {
            let base = self.system.as_deref().unwrap_or(system);
            reader.file(
                &system.join("ssh_config"),
                read::Source::System(base),
                false,
            )?;
        }
        Ok(())
    }

    pub(crate) fn aliases(&self) -> io::Result<HostDiscovery> {
        let reader = self.read(None)?;
        let mut aliases = reader.aliases;
        for alias in reader
            .conditional_aliases
            .difference(&aliases)
            .cloned()
            .collect::<Vec<_>>()
        {
            // Discovery visits conditional files speculatively. Keep only names
            // whose own configuration reaches their declaration.
            if self
                .read_with(Some(&alias), true)
                .is_ok_and(|reader| reader.aliases.contains(&alias))
            {
                aliases.insert(alias);
            }
        }
        Ok(HostDiscovery {
            aliases: aliases.into_iter().collect(),
            skipped_includes: reader.skipped_includes,
        })
    }

    fn endpoint(&self, alias: &str, opts: &read::Options) -> io::Result<Endpoint> {
        self.endpoint_with(alias, opts, None, None)
    }

    fn endpoint_with(
        &self,
        alias: &str,
        opts: &read::Options,
        user: Option<&str>,
        port: Option<&str>,
    ) -> io::Result<Endpoint> {
        let host = opts.hostname(alias)?;
        if host.contains('@') {
            return Err(invalid("HostName must contain only a host address"));
        }
        let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host
        };
        let user = user
            .or_else(|| opts.value("user"))
            .unwrap_or(&self.local_user);
        let port = port.or_else(|| opts.value("port")).unwrap_or("22");
        Endpoint::parse(&format!("{user}@{host}:{port}"))
            .ok_or_else(|| invalid("Invalid HostName, User or Port in SSH config"))
    }

    fn connection(
        &self,
        alias: &str,
        endpoint: Endpoint,
        opts: read::Options,
    ) -> io::Result<Direct> {
        let trust_name = trust_name(&endpoint, opts.value("hostkeyalias"))?;
        let paths = |key, defaults| self.paths(key, &opts, defaults, alias, &endpoint);
        let (user, global) = trust::file_defaults(&self.home, self.system.as_deref());
        let files = trust::Files::new(
            paths("userknownhostsfile", user)?,
            paths("globalknownhostsfile", global)?,
            opts.value("hashknownhosts") == Some("yes"),
        );
        let identities = paths("identityfile", default_identities(&self.home))?;
        if identities.len() > 16 {
            return Err(invalid("SSH config exceeds 16 identity files"));
        }
        Ok(Direct {
            endpoint,
            jump: false,
            trust_name,
            identities: Some(identities),
            agent: opts.value("identityagent") != Some("none"),
            identities_only: opts.value("identitiesonly") == Some("yes"),
            auth_policy: opts.auth_policy(),
            key_policy: KeyPolicy::read(&opts)?,
            preferred: algorithms::preferences(&opts)?,
            symlink_order: opts.value("sftpsymlinkorder").map(str::to_owned),
            files,
            require_known: opts.value("stricthostkeychecking") == Some("yes"),
        })
    }

    fn paths(
        &self,
        key: &str,
        options: &read::Options,
        defaults: Vec<PathBuf>,
        alias: &str,
        endpoint: &Endpoint,
    ) -> io::Result<Vec<PathBuf>> {
        let Some(values) = options.values(key) else {
            return Ok(defaults);
        };
        if matches!(values, [only] if only.eq_ignore_ascii_case("none")) {
            return Ok(Vec::new());
        }
        if values
            .iter()
            .any(|value| value.eq_ignore_ascii_case("none"))
        {
            return Err(invalid("SSH file list must contain only 'none' or paths"));
        }
        values
            .iter()
            .map(|path| {
                let path = self.configured_path(key, path, options, alias, endpoint)?;
                if matches!(key, "userknownhostsfile" | "globalknownhostsfile")
                    && trust::is_null_source(&path)
                {
                    return Ok(path);
                }
                Ok(self.cwd.join(path))
            })
            .collect()
    }

    fn configured_path(
        &self,
        key: &str,
        path: &str,
        options: &read::Options,
        alias: &str,
        endpoint: &Endpoint,
    ) -> io::Result<PathBuf> {
        if key != "globalknownhostsfile" {
            return self.expand_path(
                path,
                alias,
                endpoint,
                options.value("hostkeyalias").unwrap_or(alias),
            );
        }
        // OpenSSH expands only tilde in global host-file names.
        if path.is_empty() || path.starts_with('~') && !path.starts_with("~/") {
            return Err(invalid("Unsupported SSH filename expansion"));
        }
        Ok(key_picker::expand(Path::new(path), &self.home))
    }

    fn expand_path(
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
        let value = expand(value, |token| {
            self.filename_token(token, alias, endpoint, trust, &port)
        })?;
        let path = key_picker::expand(Path::new(&value), &self.home);
        if path.as_os_str().is_empty() {
            return Err(invalid("Empty SSH filename"));
        }
        Ok(path)
    }

    fn filename_token<'a>(
        &'a self,
        token: char,
        alias: &'a str,
        endpoint: &'a Endpoint,
        trust: &'a str,
        port: &'a str,
    ) -> Option<&'a str> {
        match token {
            '%' => Some("%"),
            'h' => Some(&endpoint.host),
            'n' => Some(alias),
            'p' => Some(port),
            'r' => Some(&endpoint.user),
            'u' => Some(&self.local_user),
            'd' => self.home.to_str(),
            'k' => Some(trust),
            _ => None,
        }
    }
}

fn trust_name(endpoint: &Endpoint, alias: Option<&str>) -> io::Result<String> {
    let Some(alias) = alias else {
        return Ok(trust::identity(&endpoint.host, endpoint.port));
    };
    if alias.is_empty()
        || alias.contains(['*', '?', '!', ',', '|', '#', '%', '@'])
        || alias
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(invalid("Invalid HostKeyAlias in SSH config"));
    }
    Ok(alias.into())
}

fn expand<'a>(input: &str, mut token: impl FnMut(char) -> Option<&'a str>) -> io::Result<String> {
    let mut result = String::new();
    let mut input = input.chars();
    while let Some(ch) = input.next() {
        if ch == '%' {
            result.push_str(
                input
                    .next()
                    .and_then(&mut token)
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

pub(crate) fn default_identities(home: &Path) -> Vec<PathBuf> {
    ["id_rsa", "id_ecdsa", "id_ed25519"]
        .map(|name| home.join(".ssh").join(name))
        .into()
}
