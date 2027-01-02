use crate::{
    app::{IgnoreMode, Pane},
    fs::{Entry, Identity},
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
};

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
    pub(super) completed_transfers: HashSet<super::OperationPath>,
    pub(super) committed_destinations: HashSet<super::OperationPath>,
    pub(super) retry_targets: HashMap<super::OperationPath, RetryTarget>,
    pub(super) retry_stages: HashSet<super::SftpPath>,
    pub(super) retrying: bool,
    pub(super) source_directories: Vec<DirectoryGuard>,
    pub(super) destination_directory: Option<Box<DirectoryGuard>>,
    retained_directories: Vec<super::recovery::NativeRecovery>,
}

#[derive(Clone, Debug)]
pub(super) struct RetryTarget {
    pub path: super::OperationPath,
    pub directory: Option<Box<super::RetryDirectory>>,
}

impl Operation {
    pub(crate) fn creates_entry(self) -> bool {
        self.creation_kind().is_some()
    }

    pub(super) fn creation_kind(self) -> Option<crate::fs::EntryKind> {
        match self {
            Self::Mkdir => Some(crate::fs::EntryKind::Directory),
            Self::CreateFile => Some(crate::fs::EntryKind::File),
            _ => None,
        }
    }
}

impl Plan {
    /// Empty-file intent is independent of the visible cursor and marks.
    pub fn create_file(destination: PathBuf) -> Self {
        Self::from_parts(Operation::CreateFile, Vec::new(), Some(destination), None)
    }

    /// Create-directory intent is independent of the visible cursor and marks.
    pub fn mkdir(destination: PathBuf) -> Self {
        Self::from_parts(Operation::Mkdir, Vec::new(), Some(destination), None)
    }

    pub(super) fn from_parts(
        operation: Operation,
        operands: Vec<Entry>,
        destination: Option<PathBuf>,
        sftp: Option<super::backend::SftpPlan>,
    ) -> Self {
        Self {
            operation,
            sftp,
            originating_pane: None,
            operands,
            destination,
            incoming_name: None,
            preview: None,
            completed: HashSet::new(),
            completed_transfers: HashSet::new(),
            committed_destinations: HashSet::new(),
            retry_targets: HashMap::new(),
            retry_stages: HashSet::new(),
            retrying: false,
            source_directories: Vec::new(),
            destination_directory: None,
            retained_directories: Vec::new(),
        }
    }
    pub(crate) fn creation_result(&self) -> Option<super::EntryResult> {
        let kind = self.operation.creation_kind()?;
        let path = if self.sftp.is_some() {
            super::OperationPath::Sftp(self.sftp_mutation_target().ok().flatten()?)
        } else {
            super::OperationPath::Local(self.destination.clone()?)
        };
        let mut result = super::EntryResult::new(path, kind);
        result.destination = Some(result.source.clone());
        Some(result)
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
        let mut plan = Self::capture_native_scope(pane, operation)?;
        require_native_destination(operation, destination.is_some())?;
        plan.destination = destination;
        Ok(plan)
    }

    fn capture_native_scope(pane: &Pane, operation: Operation) -> io::Result<Self> {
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
        if operands.is_empty() {
            return Err(invalid("No eligible operands with available identity"));
        }
        validate_marks(pane, &operands)?;
        let mut plan = Self::from_parts(operation, operands, None, None);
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
        require_native_destination(operation, destination.is_some())?;
        Ok(Self::from_parts(operation, operands, destination, None))
    }

    /// Retry incomplete roots from scratch; already committed entries remain excluded.
    ///
    /// # Errors
    /// Unknown outcomes require reconciliation. Fully completed jobs have nothing to retry.
    pub fn retry(&self, record: &super::Record) -> io::Result<Self> {
        if self.sftp.is_some() && !self.operation.creates_entry() {
            return self.retry_sftp(record);
        }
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
            .filter(|entry| {
                entry.kind == crate::fs::EntryKind::Directory
                    && entry.outcome == super::Outcome::CopiedSourceRetained
            })
            .filter_map(|entry| entry.recovery.as_ref()?.native())
            .filter(|evidence| evidence.source.is_some() && evidence.destination.is_some())
            .cloned()
            .collect();
        retry.completed.extend(
            record
                .entries
                .iter()
                .filter(|entry| entry.outcome.successful())
                .filter_map(|entry| entry.source.as_local().map(std::path::Path::to_owned)),
        );
        retry
            .operands
            .retain(|entry| !retry.completed.contains(entry.local_path()));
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
                .any(|entry| entry.destination_committed || entry.outcome.successful())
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
        let Some(name) = &self.incoming_name else {
            return Ok(());
        };
        if self.operands.len() != 1 {
            return Err(invalid("Incoming name must be one filename for one operand").into());
        }
        if let Some(root) = self
            .sftp
            .as_ref()
            .and_then(|plan| plan.destination.as_ref())
        {
            root.child(super::backend::native_protocol_name(name)?)?;
            return Ok(());
        }
        let mut parts = std::path::Path::new(name).components();
        if matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none() {
            Ok(())
        } else {
            Err(invalid("Incoming name must be one filename for one operand").into())
        }
    }
}

pub(crate) fn file_name_error(name: &std::ffi::OsStr) -> Option<&'static str> {
    #[cfg(windows)]
    {
        let Some(text) = name.to_str() else {
            return Some("Enter a valid Unicode file name on Windows");
        };
        if let Some(error) = crate::fs::win32_name_error(text) {
            return Some(error);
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

fn require_native_destination(operation: Operation, has_destination: bool) -> io::Result<()> {
    if matches!(
        operation,
        Operation::Copy | Operation::Move | Operation::Rename | Operation::Mkdir
    ) && !has_destination
    {
        return Err(invalid("An explicit destination is required"));
    }
    Ok(())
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
