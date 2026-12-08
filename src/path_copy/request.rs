//! Frozen work queued by input handling; native I/O and text generation belong to workers.
use super::{Directory, Entry, Format, Snapshot, Source, SourceIdentity, paths};
use crate::app::{App, NavigationTarget};
use russh_sftp::protocol::SftpString;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) enum PreparationError {
    Message(String),
    Cancelled,
}

impl PreparationError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Message(message) => message,
            Self::Cancelled => "SSH path validation cancelled".into(),
        }
    }
}

impl From<String> for PreparationError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for PreparationError {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}

#[derive(Debug)]
pub struct CopyRequest {
    pub scope: String,
    work: Work,
}

#[derive(Debug)]
enum Work {
    Native(Box<Native>),
    Sftp {
        pane: usize,
        values: Vec<SftpString>,
        format: paths::RemoteFormat,
    },
}

#[derive(Debug)]
struct Native {
    entries: Vec<Entry>,
    directory: Box<Directory>,
    source: Source,
    format: Format,
    base: Option<PathBuf>,
}

impl CopyRequest {
    pub(super) fn new(
        entries: Vec<Entry>,
        directory: Directory,
        source: Source,
        format: Format,
        base: Option<PathBuf>,
        scope: String,
    ) -> Self {
        Self {
            work: Work::Native(Box::new(Native {
                entries,
                directory: Box::new(directory),
                source,
                format,
                base,
            })),
            scope,
        }
    }

    pub(super) fn remote(
        entries: Vec<Entry>,
        snapshot: Snapshot,
        source: Source,
        format: paths::RemoteFormat,
        scope: String,
    ) -> Result<Self, String> {
        let NavigationTarget::Sftp(path) = snapshot.path else {
            return Err("SSH directory is unavailable".into());
        };
        let name = matches!(format, paths::RemoteFormat::Name);
        let values = if source == Source::Current {
            vec![if name {
                let raw = path.as_bytes();
                raw.rsplit(|byte| *byte == b'/')
                    .find(|part| !part.is_empty())
                    .unwrap_or(raw)
                    .into()
            } else {
                path
            }]
        } else {
            entries
                .iter()
                .map(|entry| {
                    let path = if name {
                        entry.remote_name()
                    } else {
                        entry.remote_path()
                    };
                    path.map(SftpString::from).ok_or("SSH path is unavailable")
                })
                .collect::<Result<_, _>>()?
        };
        Ok(Self {
            scope,
            work: Work::Sftp {
                pane: snapshot.pane,
                values,
                format,
            },
        })
    }

    pub(crate) fn sftp_validation_pane(&self) -> Option<usize> {
        match &self.work {
            Work::Sftp {
                pane,
                format: paths::RemoteFormat::Relative(_),
                ..
            } => Some(*pane),
            _ => None,
        }
    }

    /// Revalidate the entire frozen batch before producing any clipboard text. Run off the UI thread.
    pub fn prepare(self) -> Result<String, String> {
        self.prepare_using(crate::fs::inspect_identity)
    }

    pub(crate) fn prepare_using(
        self,
        inspect: impl FnMut(&Path) -> Entry,
    ) -> Result<String, String> {
        self.prepare_checked(inspect, missing_sftp)
            .map_err(PreparationError::message)
    }

    pub(crate) fn prepare_checked(
        self,
        mut inspect: impl FnMut(&Path) -> Entry,
        check: impl FnOnce(&[u8]) -> Result<(), PreparationError>,
    ) -> Result<String, PreparationError> {
        match self.work {
            Work::Native(work) => {
                work.validate(&mut inspect)?;
                batch(work.entries.into_iter().map(|entry| {
                    paths::text(
                        &SourceIdentity::Local(entry),
                        work.format,
                        work.base.as_deref(),
                    )
                }))
                .map_err(Into::into)
            }
            Work::Sftp { values, format, .. } => {
                if let paths::RemoteFormat::Relative(base) = &format {
                    validate_sftp_base(base, check)?;
                }
                batch(values.iter().map(|path| format.text(path.as_bytes()))).map_err(Into::into)
            }
        }
    }
}

fn batch(values: impl IntoIterator<Item = Result<String, String>>) -> Result<String, String> {
    let mut text = String::new();
    for value in values {
        let value = value?;
        if !text.is_empty() {
            text.push('\n');
        }
        if text.len().saturating_add(value.len()) > crate::clipboard::MAX_BYTES {
            return Err("Path text exceeds the 16 MiB clipboard limit; copy fewer entries".into());
        }
        text.push_str(&value);
    }
    Ok(text)
}

impl Native {
    fn validate(&self, inspect: &mut impl FnMut(&Path) -> Entry) -> Result<(), String> {
        self.directory.validate(inspect)?;
        if self.entries.is_empty()
            || (self.source != Source::Current
                && self.entries.iter().any(|entry| {
                    let fresh = inspect(entry.local_path());
                    fresh.error.is_some() || !super::same_entry(entry, &fresh)
                }))
        {
            return Err("Selected path was removed or replaced; refresh and start again".into());
        }
        self.validate_base()
    }

    fn validate_base(&self) -> Result<(), String> {
        if self.format == Format::Relative {
            let base = self
                .base
                .as_ref()
                .ok_or("Relative reference is unavailable")?;
            std::fs::read_dir(base).map_err(|error| format!(
                "Cannot read relative-path base '{}': {error}. Choose an accessible directory with Set base or Other base; selected base unchanged",
                base.display()
            ))?;
        }
        Ok(())
    }
}

fn missing_sftp(_: &[u8]) -> Result<(), PreparationError> {
    Err("SSH session is unavailable".into())
}

fn validate_sftp_base(
    path: &SftpString,
    check: impl FnOnce(&[u8]) -> Result<(), PreparationError>,
) -> Result<(), PreparationError> {
    if !path.as_bytes().starts_with(b"/") {
        return Err("The SSH server did not provide an absolute path".into());
    }
    check(path.as_bytes()).map_err(|error| {
        match error {
            PreparationError::Message(error) => {
                let shown = crate::ui::clean(&String::from_utf8_lossy(path.as_bytes()));
                let error = crate::ui::clean(&error);
                format!(
                    "Cannot read SSH relative-path base '{shown}': {}. Choose an accessible directory with Set base or Other base",
                    error.trim_end_matches('.')
                ).into()
            }
            PreparationError::Cancelled => PreparationError::Cancelled,
        }
    })
}

pub struct BaseRequest {
    snapshot: Box<Snapshot>,
    id: &'static str,
    path: NavigationTarget,
}

impl BaseRequest {
    pub(super) fn new(snapshot: Snapshot, id: &'static str, path: NavigationTarget) -> Self {
        Self {
            snapshot: Box::new(snapshot),
            id,
            path,
        }
    }

    pub(crate) fn sftp_validation_pane(&self) -> Option<usize> {
        matches!(self.path, NavigationTarget::Sftp(_)).then_some(self.snapshot.pane)
    }

    /// Validate captured directories off the UI thread before applying the result.
    pub fn prepare(self) -> Result<ValidatedBase, String> {
        self.prepare_using(crate::fs::inspect_identity)
    }

    pub(crate) fn prepare_using(
        self,
        inspect: impl FnMut(&Path) -> Entry,
    ) -> Result<ValidatedBase, String> {
        self.prepare_checked(inspect, missing_sftp)
            .map_err(PreparationError::message)
    }

    pub(crate) fn prepare_checked(
        self,
        mut inspect: impl FnMut(&Path) -> Entry,
        check: impl FnOnce(&[u8]) -> Result<(), PreparationError>,
    ) -> Result<ValidatedBase, PreparationError> {
        match &self.path {
            NavigationTarget::Sftp(path) => validate_sftp_base(path, check)?,
            NavigationTarget::Native(_) => {
                self.snapshot
                    .directory
                    .as_ref()
                    .ok_or("Native directory is unavailable")?
                    .validate(&mut inspect)?;
                self.snapshot.bases.validate_native(self.id, &mut inspect)?;
            }
        }
        Ok(ValidatedBase(self))
    }
}

/// Directory validation succeeded; only cached app-state checks remain.
pub struct ValidatedBase(BaseRequest);

impl ValidatedBase {
    /// Recheck app context when a validated worker result arrives; never retarget a captured base.
    pub fn apply(self, app: &mut App) -> Result<String, String> {
        let request = self.0;
        request.snapshot.validate_context(app)?;
        let path = request.snapshot.bases.select(request.id, app)?;
        if path != request.path {
            return Err("Relative-path base context changed; start again".into());
        }
        let shown = match path {
            NavigationTarget::Native(path) => {
                let shown = path.display().to_string();
                app.relative_path_base = path;
                shown
            }
            NavigationTarget::Sftp(path) => {
                let shown = crate::ui::clean(&String::from_utf8_lossy(path.as_bytes()));
                app.panes[request.snapshot.pane].set_sftp_relative_base(path);
                shown
            }
        };
        Ok(format!("Relative-path base set: {shown}"))
    }
}
