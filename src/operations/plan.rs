use crate::{
    app::{IgnoreMode, Pane},
    fs::{Entry, Identity},
};
use std::{collections::HashSet, io, path::PathBuf};

mod sftp;
#[cfg(test)]
mod tests;

/// The approved action; transfer destinations refer to a directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Copy,
    Move,
    Mkdir,
    CreateFile,
    Rename,
    Permissions(u32),
    ReadOnly(bool),
    Trash,
    Delete,
}

/// Approval-time native operands. Workers never consult the current pane.
#[derive(Clone, Debug)]
pub struct Plan {
    pub(super) sftp: Option<super::backend::SftpPlan>,
    pub operation: Operation,
    pub(crate) originating_pane: Option<usize>,
    pub operands: Vec<Entry>,
    pub destination: Option<PathBuf>,
    pub incoming_name: Option<std::ffi::OsString>,
    pub preview: Option<super::Preview>,
    pub(super) completed: HashSet<PathBuf>,
    pub(super) completed_sftp: HashSet<Vec<u8>>,
    pub(super) retrying: bool,
    pub(super) source_directories: Vec<DirectoryGuard>,
    pub(super) destination_directory: Option<Box<DirectoryGuard>>,
    retained_directories: Vec<super::recovery::NativeRecovery>,
}

impl Operation {
    pub(crate) fn creates_entry(self) -> bool {
        matches!(self, Self::Mkdir | Self::CreateFile)
    }
}

impl Plan {
    /// Empty-file intent is independent of the visible cursor and marks.
    pub fn create_file(destination: PathBuf) -> Self {
        Self {
            operation: Operation::CreateFile,
            ..Self::mkdir(destination)
        }
    }

    /// Create-directory intent is independent of the visible cursor and marks.
    pub fn mkdir(destination: PathBuf) -> Self {
        Self {
            operation: Operation::Mkdir,
            sftp: None,
            originating_pane: None,
            operands: Vec::new(),
            destination: Some(destination),
            incoming_name: None,
            preview: None,
            completed: HashSet::new(),
            completed_sftp: HashSet::new(),
            retrying: false,
            source_directories: Vec::new(),
            destination_directory: None,
            retained_directories: Vec::new(),
        }
    }
    /// Capture the visible working set without filesystem I/O.
    ///
    /// # Errors
    /// Rejects empty, pending, stale marked or unresolved ignore-hidden scope.
    pub fn capture(
        pane: &Pane,
        operation: Operation,
        destination: Option<PathBuf>,
    ) -> io::Result<Self> {
        if pane.pending.is_some() || pane.error.is_some() {
            return Err(invalid(
                "Wait for a successful listing before approving an operation",
            ));
        }
        if pane.ignore == IgnoreMode::Hide && pane.entries.iter().any(|e| e.ignored.is_none()) {
            return Err(invalid(
                "Ignore scope unresolved; refresh before approving an operation",
            ));
        }
        let operands: Vec<_> = pane.eligible().into_iter().cloned().collect();
        validate_marks(pane, &operands)?;
        let mut plan = Self::new(operation, operands, destination)?;
        plan.source_directories.push(DirectoryGuard::cached(pane)?);
        Ok(plan)
    }

    /// Capture explicitly selected native paths on a worker, never the render thread.
    ///
    /// # Errors
    /// Rejects missing identity, empty scope or an absent required destination.
    pub fn paths(
        operation: Operation,
        paths: Vec<PathBuf>,
        destination: Option<PathBuf>,
    ) -> io::Result<Self> {
        let operands = paths.iter().map(|path| crate::fs::inspect(path)).collect();
        let mut plan = Self::new(operation, operands, destination)?;
        for source in &plan.operands {
            if let Some(parent) = source.local_path().parent() {
                plan.source_directories
                    .push(DirectoryGuard::inspect(parent)?);
            }
        }
        Ok(plan)
    }

    fn new(
        operation: Operation,
        operands: Vec<Entry>,
        destination: Option<PathBuf>,
    ) -> io::Result<Self> {
        if operands.is_empty() || operands.iter().any(|e| e.identity.is_none()) {
            return Err(invalid("No eligible operands with available identity"));
        }
        if matches!(
            operation,
            Operation::Copy | Operation::Move | Operation::Rename | Operation::Mkdir
        ) && destination.is_none()
        {
            return Err(invalid("An explicit destination is required"));
        }
        Ok(Self {
            operation,
            sftp: None,
            originating_pane: None,
            operands,
            destination,
            incoming_name: None,
            preview: None,
            completed: HashSet::new(),
            completed_sftp: HashSet::new(),
            retrying: false,
            source_directories: Vec::new(),
            destination_directory: None,
            retained_directories: Vec::new(),
        })
    }

    /// Retry incomplete roots from scratch; already committed entries remain excluded.
    ///
    /// # Errors
    /// Unknown outcomes require reconciliation. Fully completed jobs have nothing to retry.
    pub fn retry(&self, record: &super::Record) -> io::Result<Self> {
        self.retry_eligibility(record)?;
        if self.operation.creates_entry() {
            return Ok(self.clone());
        }
        let mut retry = self.clone();
        retry.preview = None;
        retry.retrying = true;
        retry.retained_directories = record
            .entries
            .iter()
            .filter_map(|entry| {
                (entry.kind == crate::fs::EntryKind::Directory
                    && entry.outcome == super::Outcome::CopiedSourceRetained)
                    .then(|| {
                        entry
                            .recovery
                            .as_ref()
                            .and_then(super::Recovery::native)
                            .cloned()
                    })
                    .flatten()
            })
            .collect();
        retry.completed.extend(
            record
                .entries
                .iter()
                .filter(|entry| entry.outcome.successful())
                .filter_map(|entry| entry.source.as_local().map(std::path::Path::to_owned)),
        );
        if retry.sftp.is_some() {
            for entry in record.entries.iter().filter(|entry| retry_excludes(entry)) {
                match &entry.source {
                    super::OperationPath::Sftp(path) => {
                        retry.completed_sftp.insert(path.as_bytes().to_vec());
                    }
                    super::OperationPath::Local(path) => {
                        retry.completed.insert(path.clone());
                    }
                }
            }
        }
        retry.operands.retain(|entry| match &entry.remote {
            Some(remote) => !retry.completed_sftp.contains(remote.path.as_bytes()),
            None => !retry.completed.contains(entry.local_path()),
        });
        Ok(retry)
    }

    pub(super) fn retry_eligibility(&self, record: &super::Record) -> io::Result<()> {
        if record.unresolved() {
            return Err(invalid("Outcome unknown; reconcile before retry"));
        }
        if self.operation.creates_entry() {
            if record
                .entries
                .iter()
                .any(|entry| entry.outcome.successful())
            {
                return Err(invalid("No incomplete creation to retry"));
            }
            return Ok(());
        }
        if self.sftp.is_some() {
            return self.sftp_retry_eligibility(record);
        }
        let completed: HashSet<_> = record
            .entries
            .iter()
            .filter(|entry| entry.outcome.successful())
            .filter_map(|entry| entry.source.as_local())
            .collect();
        if !self.operands.iter().any(|entry| {
            !self.completed.contains(entry.local_path())
                && !completed.contains(entry.local_path().as_path())
        }) {
            return Err(invalid("No incomplete operands to retry"));
        }
        Ok(())
    }

    pub(super) fn target(&self, source: &Entry) -> Option<PathBuf> {
        self.destination.as_ref().map(|path| {
            if matches!(self.operation, Operation::Copy | Operation::Move) {
                path.join(self.incoming_name.as_deref().unwrap_or(&source.name))
            } else {
                path.clone()
            }
        })
    }

    pub(super) fn refresh_retry(&mut self) -> io::Result<()> {
        if !self.retrying {
            return Ok(());
        }
        for source in &mut self.operands {
            super::safety::revalidate(source, !source.may_recurse())
                .map_err(|error| io::Error::other(error.detail))?;
            *source = crate::fs::inspect(source.local_path());
        }
        self.retrying = false;
        Ok(())
    }

    /// Capture an already displayed target directory without I/O on the input thread.
    ///
    /// # Errors
    /// An unresolved directory identity requires a successful refresh first.
    pub fn capture_destination(&mut self, pane: &Pane) -> io::Result<()> {
        self.destination_directory = Some(Box::new(DirectoryGuard::cached(pane)?));
        Ok(())
    }

    /// Explicit target edits invalidate the old target directory's approval stamp.
    pub fn set_destination(&mut self, path: PathBuf) {
        let parent = if matches!(self.operation, Operation::Copy | Operation::Move) {
            Some(path.as_path())
        } else {
            path.parent()
        };
        if self
            .destination_directory
            .as_ref()
            .is_some_and(|guard| Some(guard.raw.as_path()) != parent)
        {
            self.destination_directory = None;
        }
        self.destination = Some(path);
    }

    pub(super) fn validate_directories(&self) -> super::safety::Result<()> {
        if let Some(super::backend::SftpPlan {
            route: super::SftpRoute::Standalone,
            ..
        }) = &self.sftp
        {
            return self.validate_sftp_mutation().map_err(Into::into);
        }
        self.validate_create_file_destination()?;
        for evidence in &self.retained_directories {
            evidence.validate_directory()?;
        }
        self.validate_incoming_name()?;
        for guard in &self.source_directories {
            guard.validate()?;
        }
        if let Some(guard) = &self.destination_directory {
            guard.validate()?;
        }
        Ok(())
    }

    fn validate_create_file_destination(&self) -> super::safety::Result<()> {
        if self.operation == Operation::CreateFile
            && self
                .destination
                .as_ref()
                .and_then(|path| path.file_name())
                .is_none_or(|name| file_name_error(name).is_some())
        {
            return Err(invalid("Enter one valid native file name").into());
        }
        Ok(())
    }

    fn validate_incoming_name(&self) -> super::safety::Result<()> {
        if let Some(name) = &self.incoming_name {
            let mut parts = std::path::Path::new(name).components();
            if self.operands.len() != 1
                || !matches!(parts.next(), Some(std::path::Component::Normal(_)))
                || parts.next().is_some()
            {
                return Err(invalid("Incoming name must be one filename for one operand").into());
            }
        }
        Ok(())
    }
}

fn retry_excludes(entry: &super::EntryResult) -> bool {
    entry.outcome.successful()
        || (entry.kind != crate::fs::EntryKind::Directory
            && entry.outcome == super::Outcome::CopiedSourceRetained)
}

pub(crate) fn file_name_error(name: &std::ffi::OsStr) -> Option<&'static str> {
    #[cfg(windows)]
    {
        let Some(text) = name.to_str() else {
            return Some("Enter a valid Unicode file name on Windows");
        };
        if text.ends_with(['.', ' ']) {
            return Some("Windows file names cannot end with a dot or space");
        }
        if text.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c)) {
            return Some("Windows file names cannot contain control characters or < > : \" | ? *");
        }
        if ["CONIN$", "CONOUT$"]
            .iter()
            .any(|name| text.eq_ignore_ascii_case(name))
        {
            return Some("Choose another file name; this is a reserved Windows device name");
        }
        let stem = text
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            })
        {
            return Some("Choose another file name; this is a reserved Windows device name");
        }
    }
    let path = std::path::Path::new(name);
    if name.as_encoded_bytes().contains(&0) || path.file_name() != Some(name) {
        return Some("Enter one file name without path separators, NUL, or dot components");
    }
    None
}

#[derive(Clone, Debug)]
pub(super) struct DirectoryGuard {
    raw: PathBuf,
    entry: Box<Entry>,
}

impl DirectoryGuard {
    fn cached(pane: &Pane) -> io::Result<Self> {
        if pane.pending.is_some() || pane.error.is_some() {
            return Err(invalid(
                "Wait for a successful listing before approving an operation",
            ));
        }
        let entry = pane.directory.clone().ok_or_else(|| {
            invalid("Directory identity unavailable; refresh before approving mutations")
        })?;
        Ok(Self {
            raw: pane.local_path().clone(),
            entry: Box::new(entry),
        })
    }
    fn inspect(raw: &std::path::Path) -> io::Result<Self> {
        let entry = crate::fs::inspect(&std::fs::canonicalize(raw)?);
        if entry.kind != crate::fs::EntryKind::Directory {
            return Err(invalid("Mutation parent is not a directory"));
        }
        Ok(Self {
            raw: raw.into(),
            entry: Box::new(entry),
        })
    }
    fn validate(&self) -> super::safety::Result<()> {
        if &std::fs::canonicalize(&self.raw)? != self.entry.local_path() {
            return Err(super::safety::changed(
                "Pane namespace changed after approval; refresh and review",
            ));
        }
        super::safety::revalidate(&self.entry, false)
    }
}

pub(super) fn same_object(a: &Identity, b: &Identity) -> bool {
    match (a.object, b.object) {
        (Some(a_object), Some(b_object)) => a_object == b_object && a.created == b.created,
        _ => a == b,
    }
}

pub(super) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn validate_marks(pane: &Pane, operands: &[Entry]) -> io::Result<()> {
    for entry in operands {
        let identity = entry
            .identity
            .as_ref()
            .ok_or_else(|| invalid("Object identity unavailable"))?;
        if let Some(mark) = pane.marks.get(entry.local_path())
            && !same_object(mark, identity)
        {
            return Err(invalid("Marked object changed; review the selection again"));
        }
    }
    Ok(())
}
