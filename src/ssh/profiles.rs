//! TFM-managed SSH connections. The file contains connection settings only.
use std::{io, path::Path};

use serde::{Deserialize, Serialize};

use super::{dialog::Method, endpoint::Endpoint};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub authentication: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

impl Profile {
    fn validate(&mut self) -> io::Result<()> {
        crate::settings::validate_profile_name(&self.name).map_err(io::Error::other)?;
        let endpoint = Endpoint::parse(&self.endpoint)
            .ok_or_else(|| io::Error::other("Use user@host[:port] for a managed SSH endpoint"))?;
        self.endpoint = endpoint.to_string();
        match (&self.authentication, &self.identity_file) {
            (Method::Key, Some(path))
                if !path.is_empty() && !path.chars().any(char::is_control) =>
            {
                Ok(())
            }
            (Method::Key, _) => Err(io::Error::other(
                "A private-key profile requires an identity file",
            )),
            (_, Some(_)) => Err(io::Error::other(
                "Only private-key profiles take an identity file",
            )),
            (_, None) => Ok(()),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Definitions {
    #[serde(default)]
    hosts: Vec<Profile>,
}

pub(crate) fn load(path: &Path) -> io::Result<Vec<Profile>> {
    let Some(file) = super::files::regular(path)? else {
        return Ok(Vec::new());
    };
    let text = super::files::text(file, 1_048_576, "SSH hosts file exceeds 1 MiB")?;
    // TOML diagnostics can echo rejected fields, including accidentally pasted secrets.
    let mut definitions: Definitions = toml::from_str(&text).map_err(|_| {
        io::Error::other("Invalid ssh-hosts.toml. Use supported connection fields only")
    })?;
    for host in &mut definitions.hosts {
        host.validate()?;
    }
    definitions
        .hosts
        .sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if definitions
        .hosts
        .windows(2)
        .any(|pair| pair[0].name == pair[1].name)
    {
        return Err(io::Error::other("Duplicate managed SSH host name"));
    }
    Ok(definitions.hosts)
}

pub(crate) enum Change {
    Add(Profile),
    Edit {
        original: Profile,
        replacement: Profile,
    },
    Remove(Profile),
}

pub(crate) fn change(path: &Path, change: Change) -> io::Result<Vec<Profile>> {
    let lock_path = path.with_extension("lock");
    let parent = lock_path
        .parent()
        .ok_or_else(|| io::Error::other("SSH hosts file has no directory"))?;
    std::fs::create_dir_all(parent)?;
    let lock = super::files::lock_file(&lock_path)?;
    lock.try_lock().map_err(io::Error::other)?;
    let result = write_locked(path, change);
    let unlocked = lock.unlock();
    result.and_then(|profiles| {
        unlocked
            .map_err(|error| {
                io::Error::other(format!("SSH hosts saved, but unlocking failed: {error}"))
            })
            .map(|()| profiles)
    })
}

fn write_locked(path: &Path, change: Change) -> io::Result<Vec<Profile>> {
    let mut hosts = load(path)?;
    match change {
        Change::Add(profile) => insert(&mut hosts, profile)?,
        Change::Edit {
            original,
            replacement,
        } => {
            remove(&mut hosts, &original)?;
            insert(&mut hosts, replacement)?;
        }
        Change::Remove(original) => remove(&mut hosts, &original)?,
    }
    store(path, hosts)
}

fn store(path: &Path, mut hosts: Vec<Profile>) -> io::Result<Vec<Profile>> {
    hosts.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let definitions = Definitions { hosts };
    let text = toml::to_string_pretty(&definitions)
        .map_err(|_| io::Error::other("Could not encode SSH hosts"))?;
    if text.len() > 1_048_576 {
        return Err(io::Error::other("SSH hosts file exceeds 1 MiB"));
    }
    crate::settings::atomic_write(path, &text)?;
    Ok(definitions.hosts)
}

fn insert(hosts: &mut Vec<Profile>, mut profile: Profile) -> io::Result<()> {
    profile.validate()?;
    if hosts.iter().any(|item| item.name == profile.name) {
        return Err(io::Error::other(
            "A managed SSH host already uses this name",
        ));
    }
    hosts.push(profile);
    Ok(())
}

fn remove(hosts: &mut Vec<Profile>, profile: &Profile) -> io::Result<()> {
    let index = hosts
        .iter()
        .position(|item| item == profile)
        .ok_or_else(|| {
            io::Error::other("The managed SSH host changed. Reopen the picker and try again")
        })?;
    hosts.remove(index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loads_named_hosts_and_normalizes_literal_endpoints() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-hosts.toml");
        assert!(load(&path).unwrap().is_empty());
        fs::write(
            &path,
            r#"
[[hosts]]
name = "Work"
endpoint = "me@SERVER"
authentication = "private-key"
identity_file = "~/.ssh/work"

[[hosts]]
name = "Home"
endpoint = "me@[::1]:2222"
authentication = "password"
"#,
        )
        .unwrap();
        let hosts = load(&path).unwrap();
        assert_eq!(hosts[0].authentication, Method::Password);
        assert_eq!(hosts[0].endpoint, "me@[::1]:2222");
        assert_eq!(hosts[1].endpoint, "me@server:22");
        assert_eq!(hosts[1].identity_file.as_deref(), Some("~/.ssh/work"));
    }

    #[test]
    fn rejects_duplicate_names_aliases_and_inconsistent_identity_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-hosts.toml");
        let invalid = [
            (
                "[[hosts]]\nname='x'\nendpoint='alias'\n",
                "managed SSH endpoint",
            ),
            (
                "[[hosts]]\nname='x'\nendpoint='a@b'\nauthentication='private-key'\n",
                "requires an identity",
            ),
            (
                "[[hosts]]\nname='x'\nendpoint='a@b'\nidentity_file='key'\n",
                "Only private-key",
            ),
            (
                "[[hosts]]\nname='x'\nendpoint='a@b'\n[[hosts]]\nname='x'\nendpoint='a@c'\n",
                "Duplicate",
            ),
        ];
        for (text, message) in invalid {
            fs::write(&path, text).unwrap();
            assert!(load(&path).unwrap_err().to_string().contains(message));
        }
    }

    #[test]
    fn rejects_persisted_secrets_without_echoing_them() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-hosts.toml");
        for field in ["password", "passphrase"] {
            fs::write(
                &path,
                format!("[[hosts]]\nname='test'\nendpoint='me@example.com'\n{field}='sensitive'\n"),
            )
            .unwrap();
            let error = load(&path).unwrap_err().to_string();
            assert!(error.contains("Invalid ssh-hosts.toml"));
            assert!(!error.contains("sensitive"));
        }
    }
}

#[cfg(test)]
mod editing_tests {
    use super::*;

    #[test]
    fn updates_are_atomic_and_reject_duplicate_names_and_stale_edits() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-hosts.toml");
        let first = Profile {
            name: "first".into(),
            endpoint: "user@localhost:22".into(),
            authentication: Method::Password,
            identity_file: None,
        };
        assert_eq!(
            change(&path, Change::Add(first.clone())).unwrap(),
            std::slice::from_ref(&first)
        );
        assert!(change(&path, Change::Add(first.clone())).is_err());
        let replacement = Profile {
            name: "second".into(),
            ..first.clone()
        };
        assert_eq!(
            change(
                &path,
                Change::Edit {
                    original: first.clone(),
                    replacement: replacement.clone()
                }
            )
            .unwrap(),
            std::slice::from_ref(&replacement)
        );
        assert!(change(&path, Change::Remove(first)).is_err());
        assert_eq!(load(&path).unwrap(), std::slice::from_ref(&replacement));
        assert!(
            change(&path, Change::Remove(replacement))
                .unwrap()
                .is_empty()
        );
        assert!(load(&path).unwrap().is_empty());
    }
}
