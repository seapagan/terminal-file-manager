//! The direct SSH form owns secrets until they are handed to the worker.
use std::{path::PathBuf, sync::Arc};

use russh::CryptoVec;

use super::{
    endpoint::Endpoint,
    history::{self, Recent},
    key_picker::Picker,
    profiles::{Change, Profile},
};
pub(crate) mod hosts;
mod prompts;
mod search;
use crate::editor::Editor;
use hosts::{Entry, Section};
pub(crate) use prompts::{Exchange, Offer, Round, wait};
pub(crate) use search::Search;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Field {
    #[default]
    Endpoint,
    Method,
    Identity,
    Name,
    Secret,
    Answer(usize),
    Search,
    Result(usize),
    Button(usize),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Method {
    #[default]
    Automatic,
    Agent,
    #[serde(rename = "private-key")]
    Key,
    Password,
    #[serde(rename = "keyboard-interactive")]
    Interactive,
}

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Agent => "SSH agent",
            Self::Key => "Private key",
            Self::Password => "Password",
            Self::Interactive => "Keyboard-interactive",
        }
    }

    pub fn step(self, delta: isize) -> Self {
        let methods = [
            Self::Automatic,
            Self::Key,
            Self::Interactive,
            Self::Agent,
            Self::Password,
        ];
        let index = methods
            .iter()
            .position(|method| *method == self)
            .expect("listed method");
        methods[(index as isize + delta).rem_euclid(methods.len() as isize) as usize]
    }
}

pub(crate) enum SessionAction {
    Disconnect(usize),
    Reconnect,
    CancelReconnect { pane: usize, context: u64 },
}

#[derive(Default)]
pub(crate) struct Dialog {
    pub pane: usize,
    pub session_menu: bool,
    pub session_scroll: usize,
    pub link: Option<crate::app::Link>,
    pub reconnect: bool,
    pub reconnect_key: Option<PathBuf>,
    pub connected: Option<Endpoint>,
    pub capabilities: super::capabilities::Capabilities,
    pub hosts: Option<Search<Entry>>,
    pub aliases: Vec<String>,
    pub duplicate_alias: Option<String>,
    pub duplicate_pending: bool,
    pub draft_note: Option<String>,
    pub discover_hosts: bool,
    pub management: Option<Management>,
    pub save_pending: Option<std::sync::Arc<()>>,
    pub focus: Field,
    pub method: Method,
    pub endpoint: String,
    pub identity: String,
    secret: CryptoVec,
    pub editors: [Editor; 2],
    pub picker: Option<Picker>,
    pub trust: Option<Challenge>,
    pub confirm: Option<tokio::sync::oneshot::Sender<bool>>,
    pub round: Option<Round>,
    pub choice: usize,
    picked: Option<PathBuf>,
    managed: Option<String>,
    pub error: Option<&'static str>,
    pub connecting: bool,
    pub input_stage: Arc<()>,
}

pub(crate) enum Management {
    Edit {
        source: EditSource,
        name: String,
        editor: Editor,
    },
    Remove(Entry),
}

pub(crate) enum EditSource {
    New,
    Promote(Endpoint),
    Manual(Endpoint),
    Managed(Profile),
}

pub(crate) enum HostChange {
    History(history::Change),
    Profiles(Change, Option<history::Change>),
}

#[derive(Clone)]
pub(crate) enum Host {
    OpenSsh(String),
    Recent(Endpoint),
    Managed(Profile),
}

impl Host {
    pub(crate) fn label(&self, source: bool) -> String {
        let (label, origin) = match self {
            Self::OpenSsh(alias) => (alias.clone(), "OpenSSH"),
            Self::Recent(endpoint) => (endpoint.to_string(), "Manual"),
            Self::Managed(profile) => (format!("{} · {}", profile.name, profile.endpoint), "TFM"),
        };
        if source {
            format!("{label} · {origin}")
        } else {
            label
        }
    }

    pub(crate) fn recent(&self) -> Recent {
        match self {
            Self::OpenSsh(alias) => Recent::OpenSsh(alias.clone()),
            Self::Recent(endpoint) => Recent::Manual(endpoint.clone()),
            Self::Managed(profile) => Recent::Managed(profile.name.clone()),
        }
    }

    pub(crate) fn section(&self) -> Section {
        match self {
            Self::OpenSsh(_) => Section::OpenSsh,
            Self::Recent(_) => Section::Recent,
            Self::Managed(_) => Section::Managed,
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
    Managed(Endpoint, String),
}

impl Target {
    pub(crate) fn recent(&self) -> Recent {
        match self {
            Self::Manual(endpoint) => Recent::Manual(endpoint.clone()),
            Self::Managed(_, name) => Recent::Managed(name.clone()),
            Self::OpenSsh(alias) => Recent::OpenSsh(alias.clone()),
        }
    }
}

pub(crate) enum Auth {
    Automatic,
    Agent,
    Key(PathBuf, CryptoVec),
    Password(CryptoVec),
    Interactive,
}

impl Dialog {
    pub(crate) fn choosing_action(&self) -> bool {
        self.trust.is_some()
            || self.session_menu
            || self.duplicate_pending
            || matches!(self.management, Some(Management::Remove(_)))
    }

    pub(crate) fn can_pick_host(&self) -> bool {
        !self.connecting && self.management.is_none() && !self.reconnect
    }

    pub(crate) fn can_pick_key(&self) -> bool {
        !self.connecting && !self.reconnect && self.method == Method::Key
    }

    pub fn fields(&self) -> &'static [Field] {
        use Field::{Endpoint, Identity, Method as AuthMethod, Name, Secret};
        if self.reconnect {
            return if matches!(
                self.method,
                Method::Automatic | Method::Agent | Method::Interactive
            ) {
                &[]
            } else {
                &[Secret]
            };
        }
        if matches!(
            self.management,
            Some(Management::Edit {
                source: EditSource::Manual(_),
                ..
            })
        ) {
            return &[Endpoint];
        }
        if matches!(self.management, Some(Management::Edit { .. })) {
            return if self.method == Method::Key {
                &[Name, Endpoint, AuthMethod, Identity]
            } else {
                &[Name, Endpoint, AuthMethod]
            };
        }
        match self.method {
            Method::Automatic | Method::Agent | Method::Interactive => &[Endpoint, AuthMethod],
            Method::Key => &[Endpoint, AuthMethod, Identity, Secret],
            Method::Password => &[Endpoint, AuthMethod, Secret],
        }
    }

    pub fn step(&mut self, delta: isize, buttons: impl Iterator<Item = usize>) {
        let inputs = match &mut self.round {
            Some(round) => {
                round.scroll = None;
                (0..round.prompts.len())
                    .map(Field::Answer)
                    .collect::<Vec<_>>()
            }
            None => self.fields().to_vec(),
        };
        let fields: Vec<_> = inputs
            .into_iter()
            .chain(buttons.map(Field::Button))
            .collect();
        if fields.is_empty() {
            return;
        }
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

    pub fn editor(&mut self) -> Option<(&mut String, &mut Editor)> {
        match self.focus {
            Field::Name => {
                let Some(Management::Edit { name, editor, .. }) = &mut self.management else {
                    return None;
                };
                Some((name, editor))
            }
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
        self.managed = None;
        let endpoint = match host {
            Host::OpenSsh(alias) => alias,
            Host::Recent(endpoint) => endpoint.to_string(),
            Host::Managed(profile) => {
                self.managed = Some(profile.name);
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
                    self.managed = None;
                }
                _ => {}
            }
        }
    }

    pub(crate) fn selected_host(&self) -> Option<&Entry> {
        let search = self.hosts.as_ref()?;
        search
            .matches()
            .nth(search.selected)
            .map(|(entry, _)| entry)
    }

    pub(crate) fn edit_profile(&mut self, source: EditSource, draft: Option<Profile>) {
        let draft = draft.unwrap_or_else(|| match &source {
            EditSource::Managed(profile) => profile.clone(),
            EditSource::Manual(endpoint) | EditSource::Promote(endpoint) => Profile {
                name: String::new(),
                endpoint: endpoint.to_string(),
                authentication: Method::Automatic,
                identity_file: None,
            },
            EditSource::New => Profile {
                name: String::new(),
                endpoint: String::new(),
                authentication: Method::Automatic,
                identity_file: None,
            },
        });
        let name = draft.name.clone();
        self.pick_host(Host::Managed(draft));
        self.editors = Default::default();
        self.managed = None;
        self.error = None;
        self.draft_note = None;
        self.focus = if matches!(source, EditSource::Manual(_)) {
            Field::Endpoint
        } else {
            Field::Name
        };
        self.management = Some(Management::Edit {
            source,
            name,
            editor: Editor::default(),
        });
    }

    pub(crate) fn end_management(&mut self) {
        if self.management.is_some() {
            *self = Self {
                pane: self.pane,
                connected: self.connected.take(),
                ..Self::default()
            };
        }
    }

    pub(crate) fn change(&self) -> Result<HostChange, &'static str> {
        match self
            .management
            .as_ref()
            .ok_or("No SSH host is being edited")?
        {
            Management::Remove(entry) if entry.section == Section::Recent => Ok(
                HostChange::History(history::Change::Remove(entry.host.recent())),
            ),
            Management::Remove(Entry {
                host: Host::Managed(profile),
                ..
            }) => Ok(HostChange::Profiles(
                Change::Remove(profile.clone()),
                Some(history::Change::Remove(Recent::Managed(
                    profile.name.clone(),
                ))),
            )),
            Management::Remove(_) => Err("This host is read-only."),
            Management::Edit { source, name, .. } => self.edit_change(source, name),
        }
    }

    fn edit_change(&self, source: &EditSource, name: &str) -> Result<HostChange, &'static str> {
        let replace = |original, replacement| history::Change::Replace {
            original,
            replacement,
        };
        if let EditSource::Manual(original) = source {
            let endpoint = Endpoint::parse(&self.endpoint).ok_or("Enter user@host[:port].")?;
            return Ok(HostChange::History(replace(
                Recent::Manual(original.clone()),
                Recent::Manual(endpoint),
            )));
        }
        let profile = Profile {
            name: name.into(),
            endpoint: self.endpoint.clone(),
            authentication: self.method,
            identity_file: self.profile_identity()?,
        };
        let replacement = Recent::Managed(name.into());
        let (change, recent) = match source {
            EditSource::Managed(original) => (
                Change::Edit {
                    original: original.clone(),
                    replacement: profile,
                },
                Some(history::Change::RenameManaged {
                    original: original.name.clone(),
                    replacement: name.into(),
                }),
            ),
            EditSource::Promote(endpoint) => (
                Change::Add(profile),
                Some(replace(Recent::Manual(endpoint.clone()), replacement)),
            ),
            _ => (Change::Add(profile), None),
        };
        Ok(HostChange::Profiles(change, recent))
    }

    fn profile_identity(&self) -> Result<Option<String>, &'static str> {
        if self.method != Method::Key {
            return Ok(None);
        }
        let path = match self.picked.as_deref() {
            Some(path) => path
                .to_str()
                .ok_or("This key path cannot be saved as Unicode.")?,
            None => &self.identity,
        };
        Ok(Some(path.to_owned()))
    }

    pub fn request(&mut self) -> Result<Connect, &'static str> {
        let target = self.target()?;
        let auth = match self.method {
            Method::Automatic => Auth::Automatic,
            Method::Agent => Auth::Agent,
            Method::Interactive => Auth::Interactive,
            Method::Key => Auth::Key(self.requested_key()?, std::mem::take(&mut self.secret)),
            Method::Password if self.secret.is_empty() => return Err("Enter your SSH password."),
            Method::Password => Auth::Password(std::mem::take(&mut self.secret)),
        };
        Ok(Connect { target, auth })
    }

    fn requested_key(&self) -> Result<PathBuf, &'static str> {
        self.reconnect_key
            .clone()
            .or_else(|| self.picked.clone())
            .or_else(|| (!self.identity.is_empty()).then(|| (&self.identity).into()))
            .ok_or("Enter your private key path.")
    }

    fn target(&self) -> Result<Target, &'static str> {
        let name = self.endpoint.trim();
        if let Some(endpoint) = Endpoint::parse(name) {
            return Ok(match &self.managed {
                Some(name) => Target::Managed(endpoint, name.clone()),
                None => Target::Manual(endpoint),
            });
        }
        if super::config::alias_name(name) {
            return Ok(Target::OpenSsh(name.to_ascii_lowercase()));
        }
        Err("Enter an OpenSSH alias or user@host[:port].")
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
