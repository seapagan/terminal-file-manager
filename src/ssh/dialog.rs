//! The direct SSH form owns secrets until they are handed to the worker.
use std::path::PathBuf;

use russh::CryptoVec;

use super::{endpoint::Endpoint, key_picker::Picker, profiles::Profile};
mod search;
use crate::editor::Editor;
pub(crate) use search::Search;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Field {
    #[default]
    Endpoint,
    Method,
    Identity,
    Secret,
    Search,
    Result(usize),
    Button(usize),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Method {
    #[default]
    Agent,
    #[serde(rename = "private-key")]
    Key,
    Password,
}

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "SSH agent",
            Self::Key => "Private key",
            Self::Password => "Password",
        }
    }

    pub fn step(self, delta: isize) -> Self {
        [Self::Agent, Self::Key, Self::Password][(self as isize + delta).rem_euclid(3) as usize]
    }
}

#[derive(Default)]
pub(crate) struct Dialog {
    pub pane: usize,
    pub session_menu: bool,
    pub connected: Option<Endpoint>,
    pub hosts: Option<Search<Host>>,
    pub discover_hosts: bool,
    pub focus: Field,
    pub method: Method,
    pub endpoint: String,
    pub identity: String,
    secret: CryptoVec,
    pub editors: [Editor; 2],
    pub picker: Option<Picker>,
    pub trust: Option<Challenge>,
    pub choice: usize,
    picked: Option<PathBuf>,
    managed: bool,
    pub error: Option<&'static str>,
    pub connecting: bool,
}

#[derive(Clone)]
pub(crate) enum Host {
    OpenSsh(String),
    Recent(Endpoint),
    Managed(Profile),
}

impl Host {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::OpenSsh(alias) => format!("{alias} · OpenSSH"),
            Self::Recent(endpoint) => format!("{endpoint} · Recent"),
            Self::Managed(profile) => format!("{} · {} · TFM", profile.name, profile.endpoint),
        }
    }
}

pub(crate) struct Challenge {
    pub identity: String,
    pub endpoint: String,
    pub algorithm: String,
    pub fingerprint: String,
}

pub(crate) struct Connect {
    pub target: Target,
    pub auth: Auth,
}

pub(crate) enum Target {
    Manual(Endpoint),
    OpenSsh(String),
    Managed(Endpoint),
}

pub(crate) enum Auth {
    Agent,
    Key(PathBuf, CryptoVec),
    Password(CryptoVec),
}

impl Dialog {
    pub fn fields(&self) -> &'static [Field] {
        use Field::{Endpoint, Identity, Method as AuthMethod, Secret};
        match self.method {
            Method::Agent => &[Endpoint, AuthMethod],
            Method::Key => &[Endpoint, AuthMethod, Identity, Secret],
            Method::Password => &[Endpoint, AuthMethod, Secret],
        }
    }

    pub fn step(&mut self, delta: isize, buttons: impl Iterator<Item = usize>) {
        let fields: Vec<_> = self
            .fields()
            .iter()
            .copied()
            .chain(buttons.map(Field::Button))
            .collect();
        let index = fields
            .iter()
            .position(|field| *field == self.focus)
            .unwrap_or(0);
        self.focus = fields[(index as isize + delta).rem_euclid(fields.len() as isize) as usize];
    }

    pub fn change_method(&mut self, delta: isize) {
        self.method = self.method.step(delta);
        self.secret.clear();
        self.error = None;
    }

    pub fn secret_text(&self) -> &str {
        secret_text(&self.secret)
    }

    pub fn append_secret(&mut self, text: &str, limit: usize) {
        if self.secret.len() + text.len() <= limit {
            self.secret.extend(text.as_bytes());
        }
    }

    pub fn erase_secret(&mut self) {
        let width = self
            .secret_text()
            .chars()
            .next_back()
            .map_or(0, char::len_utf8);
        self.secret.resize(self.secret.len() - width);
    }

    pub fn editor(&mut self) -> Option<(&mut String, &mut Editor)> {
        match self.focus {
            Field::Endpoint => Some((&mut self.endpoint, &mut self.editors[0])),
            Field::Identity => Some((&mut self.identity, &mut self.editors[1])),
            _ => None,
        }
    }

    pub fn pick(&mut self, path: PathBuf) {
        self.identity = path.to_string_lossy().into_owned();
        self.picked = Some(path);
        self.focus = Field::Identity;
        self.picker = None;
    }

    pub fn pick_host(&mut self, host: Host) {
        self.managed = matches!(&host, Host::Managed(_));
        let endpoint = match host {
            Host::OpenSsh(alias) => alias,
            Host::Recent(endpoint) => endpoint.to_string(),
            Host::Managed(profile) => {
                self.method = profile.authentication;
                self.identity = profile.identity_file.unwrap_or_default();
                self.picked = None;
                self.editors[1] = Editor::default();
                self.secret.clear();
                profile.endpoint
            }
        };
        if self.endpoint != endpoint {
            self.secret.clear();
            self.editors[0] = Editor::default();
        }
        self.endpoint = endpoint;
        self.focus = Field::Endpoint;
        self.hosts = None;
    }

    pub fn field_edited(&mut self, edit: crate::editor::Edit) {
        if edit == crate::editor::Edit::Changed {
            match self.focus {
                Field::Identity => self.picked = None,
                Field::Endpoint => {
                    self.secret.clear();
                    self.managed = false;
                }
                _ => {}
            }
        }
    }

    pub fn request(&mut self) -> Result<Connect, &'static str> {
        let target = if let Some(endpoint) = Endpoint::parse(&self.endpoint) {
            if self.managed {
                Target::Managed(endpoint)
            } else {
                Target::Manual(endpoint)
            }
        } else if super::config::alias_name(self.endpoint.trim()) {
            Target::OpenSsh(self.endpoint.trim().to_ascii_lowercase())
        } else {
            return Err("Enter an OpenSSH alias or user@host[:port].");
        };
        let auth = match self.method {
            Method::Agent => Auth::Agent,
            Method::Key if self.identity.is_empty() => return Err("Enter your private key path."),
            Method::Key => Auth::Key(
                self.picked
                    .clone()
                    .unwrap_or_else(|| (&self.identity).into()),
                std::mem::take(&mut self.secret),
            ),
            Method::Password if self.secret.is_empty() => return Err("Enter your SSH password."),
            Method::Password => Auth::Password(std::mem::take(&mut self.secret)),
        };
        Ok(Connect { target, auth })
    }
}

pub(crate) fn secret_text(secret: &CryptoVec) -> &str {
    std::str::from_utf8(secret).expect("text input contains UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_to_a_recent_host_clears_the_pending_secret() {
        let mut dialog = Dialog {
            endpoint: "user@first".into(),
            ..Default::default()
        };
        dialog.append_secret("first-host-password", 40);
        dialog.pick_host(Host::Recent(Endpoint::parse("user@second").unwrap()));
        assert_eq!(dialog.endpoint, "user@second:22");
        assert!(dialog.secret_text().is_empty());
        assert_eq!(dialog.focus, Field::Endpoint);
    }
}
