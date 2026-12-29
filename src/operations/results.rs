use crate::fs::{Entry, EntryKind};
use std::{path::Path, sync::Arc};

use super::OperationPath;

/// Stronger verification is opt-in; metadata never proves byte equality.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub checksum: bool,
}

/// Stages describe observed lifecycle transitions, not queued intentions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Reading,
    Transferring,
    Verifying,
    Publishing,
    Verified,
    Committed,
    Removing,
}

/// Observed payload rate and remaining transfer time.
#[derive(Clone, Copy, Debug)]
pub struct TransferEstimate {
    pub bytes_per_second: f64,
    pub seconds_remaining: f64,
}

/// Conflict responses are scoped by the worker to one job and conflict class.
#[derive(Clone, Debug)]
pub enum Decision {
    Skip,
    Replace,
    KeepBoth,
    RenameDestination(String),
    Newer,
    Cancel,
    All(Box<Decision>),
    ReservationFailed(std::io::ErrorKind, String),
    ReservedStages(Vec<super::SftpPath>),
}

/// Worker events contain native identities; rendering must sanitize display text.
#[derive(Clone, Debug)]
pub enum Event {
    OwnedStage {
        root: Box<Entry>,
        payload: Box<Entry>,
    },
    Progress {
        source: Arc<OperationPath>,
        destination: Arc<OperationPath>,
        stage: Stage,
        bytes: u64,
        estimate: Option<TransferEstimate>,
    },
    ReserveDestination(OperationPath),
    ReserveStages {
        first: super::SftpPath,
        count: usize,
    },
    Conflict {
        source: Box<Entry>,
        destination: Box<Entry>,
        paths: Option<Box<[super::OperationPath; 2]>>,
        replace_available: bool,
        newer_available: bool,
    },
    DestinationName {
        source: Box<Entry>,
        reason: String,
        text: String,
        win32_remote: bool,
        editor: crate::editor::Editor,
    },
}

pub(crate) fn destination_name_error(text: &str, win32_remote: bool) -> Option<&'static str> {
    if win32_remote {
        crate::fs::win32_name_error(text)
    } else {
        super::plan::file_name_error(text.as_ref())
    }
}

impl Event {
    pub(super) fn native_progress(
        source: &Path,
        destination: &Path,
        stage: Stage,
        bytes: u64,
    ) -> Self {
        Self::Progress {
            source: Arc::new(source.to_path_buf().into()),
            destination: Arc::new(destination.to_path_buf().into()),
            stage,
            bytes,
            estimate: None,
        }
    }

    pub(crate) fn destination_is_protected(&self) -> bool {
        matches!(
            self,
            Self::Conflict {
                replace_available: false,
                ..
            }
        )
    }
}

/// Source retention and unknown outcomes are distinct from completed moves.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Outcome {
    Completed,
    /// Windows Shell completed permanent deletion under its explicit warning policy.
    #[cfg(any(windows, test))]
    PermanentlyDeleted,
    Skipped,
    Failed,
    Changed,
    Cancelled,
    CopiedSourceRetained,
    OutcomeUnknown,
    /// Native OS reported permanent deletion during a recoverable Trash request.
    SafetyIncident,
}

impl Outcome {
    pub(crate) fn successful(self) -> bool {
        #[cfg(any(windows, test))]
        if self == Self::PermanentlyDeleted {
            return true;
        }
        self == Self::Completed
    }
}

/// One actual recursive entry outcome; partial directories are never completed.
#[derive(Clone, Debug)]
pub struct EntryResult {
    pub trash: Option<TrashResult>,
    pub recovery: Option<super::Recovery>,
    pub source: super::OperationPath,
    pub destination: Option<super::OperationPath>,
    pub kind: EntryKind,
    pub outcome: Outcome,
    pub bytes: u64,
    pub checksum_verified: bool,
    /// The job published this destination even if source cleanup did not complete.
    pub destination_committed: bool,
    pub created_directory: bool,
    /// Observed destination for resuming an incomplete directory transfer.
    pub retry_directory: Option<Box<RetryDirectory>>,
    pub inspection: Option<Box<super::RecoveryInspection>>,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct RetryDirectory {
    pub(super) observed: Option<Entry>,
    pub(super) finalize: bool,
}

impl EntryResult {
    pub(super) fn new(source: super::OperationPath, kind: EntryKind) -> Self {
        Self {
            source,
            kind,
            recovery: None,
            trash: None,
            destination: None,
            outcome: Outcome::Completed,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: String::new(),
        }
    }

    pub(super) fn finish(&mut self, outcome: super::safety::Result<()>) -> bool {
        if let Err(error) = outcome {
            self.outcome = error.outcome;
            self.detail = error.detail;
        }
        self.outcome == Outcome::Completed
    }

    pub(super) fn note(&mut self, detail: &str) {
        if !self.detail.is_empty() {
            self.detail.push(' ');
        }
        self.detail.push_str(detail);
    }

    pub(super) fn report_compression(&mut self, source: &Entry, target: Option<&Entry>) {
        if self.kind != EntryKind::File {
            return;
        }
        let before = super::transfer::compression(source);
        match (before, target.map(super::transfer::compression)) {
            (Some(a), Some(Some(b))) if a != b => {
                self.note("The destination file's NTFS compression differs from the source.");
            }
            (Some(true), None) => {
                self.note("SFTP does not carry the source file's NTFS compression attribute.");
            }
            _ => {}
        }
    }

    pub(super) fn source_removal_failed(&mut self, error: super::safety::Failure) {
        self.outcome = if error.outcome == Outcome::OutcomeUnknown {
            Outcome::OutcomeUnknown
        } else {
            Outcome::CopiedSourceRetained
        };
        self.note(&error.detail);
    }
}

/// Recursive inventory was validated before the single top-level Trash move.
#[derive(Clone, Debug)]
pub struct TrashResult {
    pub receipt: super::trash::Receipt,
    pub validated_files: u64,
    pub validated_directories: u64,
}

/// In-session evidence retained after progress and toasts expire.
#[derive(Clone, Debug, Default)]
pub struct Record {
    pub entries: Vec<EntryResult>,
}

impl Record {
    /// Group exact recorded causes without merging distinct outcomes or losing evidence.
    pub(crate) fn failure_groups(&self) -> Vec<(Outcome, &str, usize)> {
        let mut groups = Vec::<(Outcome, &str, usize)>::new();
        let mut positions = std::collections::HashMap::new();
        for entry in &self.entries {
            if entry.outcome.successful()
                || entry.outcome == Outcome::Skipped
                || entry.detail.is_empty()
            {
                continue;
            }
            let key = (entry.outcome, entry.detail.as_str());
            if let Some(&index) = positions.get(&key) {
                let group: &mut (Outcome, &str, usize) = &mut groups[index];
                group.2 += 1;
            } else {
                positions.insert(key, groups.len());
                groups.push((key.0, key.1, 1));
            }
        }
        groups
    }

    /// Observed transferred bytes, including copied-but-source-retained data.
    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.bytes).sum()
    }
    /// Completed non-directory entries, excluding retained move sources.
    pub fn completed_files(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.kind != EntryKind::Directory && e.outcome == Outcome::Completed)
            .count()
    }
    /// Only newly created directories whose whole subtree completed.
    pub fn completed_directories(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.created_directory && e.outcome == Outcome::Completed)
            .count()
    }
    /// A critical incident is irreversible and never offered as reconciliation.
    pub fn incident(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.outcome == Outcome::SafetyIncident)
    }
    /// Retained ownership evidence is required for an unknown-outcome inspection.
    pub fn reconcilable(&self) -> bool {
        !self.incident()
            && self.entries.iter().any(|entry| {
                super::recovery::sftp_recovery_pending(entry)
                    || entry.outcome == Outcome::OutcomeUnknown && entry.recovery.is_some()
            })
    }
    pub(super) fn retains_operands(&self) -> bool {
        self.entries.iter().any(|entry| match entry.outcome {
            Outcome::SafetyIncident => true,
            Outcome::OutcomeUnknown => entry
                .recovery
                .as_ref()
                .and_then(super::Recovery::sftp)
                .is_none_or(super::SftpRecovery::needs_operand_claims),
            _ => false,
        })
    }

    pub(super) fn retained_sftp_stages(&self) -> impl Iterator<Item = &super::SftpPath> {
        self.entries.iter().filter_map(|entry| {
            match entry.recovery.as_ref()?.sftp_stage()?.stage.as_ref()? {
                super::OperationPath::Sftp(path) => Some(path),
                super::OperationPath::Local(_) => None,
            }
        })
    }

    pub(super) fn retryable_sftp_stages(&self) -> impl Iterator<Item = &super::SftpPath> {
        let settled = !self.unresolved();
        self.entries.iter().filter_map(move |entry| {
            let stage = entry.recovery.as_ref()?.sftp_stage()?;
            if !settled
                || entry.outcome != Outcome::Failed
                || entry.destination_committed
                || !stage.verified_before_publication()
            {
                return None;
            }
            match stage.stage.as_ref()? {
                super::OperationPath::Sftp(path) => Some(path),
                super::OperationPath::Local(_) => None,
            }
        })
    }

    /// Unresolved mutation outcomes block retry.
    pub fn unresolved(&self) -> bool {
        self.entries
            .iter()
            .any(|e| matches!(e.outcome, Outcome::OutcomeUnknown | Outcome::SafetyIncident))
    }
}
