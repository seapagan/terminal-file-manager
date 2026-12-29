use super::{
    Operation, Outcome, Plan, Record,
    safety::{self, Parents, Result},
    staging,
};
use crate::fs::Entry;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

mod remote;
pub(crate) use remote::visit_evidence;
pub use remote::{RecoveryInspection, SftpRecovery, SftpRecoveryPhase};

/// Backend-specific evidence retained by the existing job record.
#[derive(Clone, Debug)]
pub enum Recovery {
    Native(Box<NativeRecovery>),
    /// Setup stopped before publication. These names permit inspection, not cleanup.
    AbandonedDownload {
        root: PathBuf,
        sibling: Option<PathBuf>,
    },
    Sftp(Box<SftpRecovery>),
    /// A published move left a private stage and an unresolved source removal.
    Move {
        cleanup: Box<SftpRecovery>,
        removal: Box<Recovery>,
    },
}

impl Recovery {
    pub fn staging_path(&self) -> Option<&Path> {
        match self {
            Self::AbandonedDownload { root, .. } => Some(root),
            _ => self.native()?.staging_path(),
        }
    }

    pub(crate) fn allows_sftp_exit(&self) -> bool {
        matches!(
            self.mutation(),
            Self::Sftp(_) | Self::AbandonedDownload { .. }
        )
    }

    pub(super) fn native(&self) -> Option<&NativeRecovery> {
        let Self::Native(evidence) = self.mutation() else {
            return None;
        };
        Some(evidence)
    }

    pub(super) fn native_mut(&mut self) -> Option<&mut NativeRecovery> {
        match self {
            Self::Native(evidence) => Some(evidence),
            Self::Sftp(_) | Self::AbandonedDownload { .. } => None,
            Self::Move { removal, .. } => removal.native_mut(),
        }
    }

    fn mutation(&self) -> &Self {
        match self {
            Self::Move { removal, .. } => removal,
            evidence => evidence,
        }
    }

    /// SFTP evidence for the entry outcome, independent of retained stage cleanup.
    pub(crate) fn sftp(&self) -> Option<&SftpRecovery> {
        let Self::Sftp(evidence) = self.mutation() else {
            return None;
        };
        Some(evidence)
    }

    pub(crate) fn sftp_evidence(&self) -> impl Iterator<Item = &SftpRecovery> {
        let cleanup = match self {
            Self::Move { cleanup, .. } => Some(cleanup.as_ref()),
            _ => None,
        };
        cleanup.into_iter().chain(self.sftp())
    }

    pub(crate) fn sftp_stage(&self) -> Option<&SftpRecovery> {
        self.sftp_evidence()
            .find(|evidence| evidence.stage.is_some())
    }
}

pub(crate) use remote::{exit_report_jobs, write_exit_report};
pub(super) use remote::{inspect_sftp, sftp_recovery_pending};

/// Exact ownership evidence survives uncertain cleanup; display text is never parsed as a path.
#[derive(Clone, Debug)]
pub struct NativeRecovery {
    pub(super) source: Option<Entry>,
    pub(super) destination: Option<PathBuf>,
    pub(super) previous: Option<Entry>,
    pub(super) committed: Option<Entry>,
    pub(super) staging: Option<Staging>,
    pub(super) guards: Vec<Parents>,
}

#[derive(Clone, Debug)]
pub(super) struct Staging {
    pub root: Entry,
    pub payload: Entry,
}

impl NativeRecovery {
    pub fn staging_path(&self) -> Option<&Path> {
        self.staging
            .as_ref()
            .map(|stage| stage.root.local_path().as_path())
    }

    pub(super) fn directory(source: &Entry, target: &Entry, guards: &[Parents; 2]) -> Self {
        Self {
            source: Some(source.clone()),
            destination: Some(target.local_path().clone()),
            previous: None,
            committed: Some(target.clone()),
            staging: None,
            guards: guards.to_vec(),
        }
    }

    pub(super) fn source_removal(source: &Entry, guard: &Parents) -> Self {
        Self {
            source: Some(source.clone()),
            destination: None,
            previous: None,
            committed: None,
            staging: None,
            guards: vec![guard.clone()],
        }
    }

    fn cleanup(&self) -> Result<()> {
        let Some(stage) = &self.staging else {
            return Ok(());
        };
        if safety::existing(stage.root.local_path())?.is_none() {
            return Ok(());
        }
        safety::revalidate(&stage.root, false)?;
        if safety::existing(stage.payload.local_path())?.is_some() {
            safety::owned_object(&stage.payload)?;
            staging::remove_leaf(stage.payload.local_path())?;
        }
        fs::remove_dir(stage.root.local_path())?;
        Ok(())
    }

    fn destination_evidence(&self) -> Result<Entry> {
        if let Some(committed) = &self.committed {
            return Ok(committed.clone());
        }
        if let Some(stage) = &self.staging {
            let mut expected = stage.payload.clone();
            expected.path.clone_from(&self.destination);
            return Ok(expected);
        }
        Err(safety::changed(
            "Committed destination identity unavailable",
        ))
    }

    fn inspect(&self, operation: Operation) -> Result<(Outcome, &'static str)> {
        match (&self.destination, &self.staging) {
            (None, _) => {
                self.validate_parents()?;
                Ok((
                    self.committed_outcome(operation)?,
                    "Inspected the native source after acknowledged remote publication",
                ))
            }
            (Some(_), None) => self.directory_outcome(),
            (Some(_), Some(_)) => self.inspect_staged(operation),
        }
    }

    fn inspect_staged(&self, operation: Operation) -> Result<(Outcome, &'static str)> {
        self.validate_parents()?;
        let destination = self.destination_evidence()?;
        if safety::revalidate(&destination, true).is_ok() {
            let outcome = self.committed_outcome(operation)?;
            self.cleanup()?;
            safety::revalidate(&destination, true)?;
            return Ok((
                outcome,
                "Reconciled committed destination; no source removal reissued",
            ));
        }
        self.retained_outcome()
    }

    fn directory_outcome(&self) -> Result<(Outcome, &'static str)> {
        self.validate_directory()?;
        Ok((
            Outcome::CopiedSourceRetained,
            "Reconciled child outcomes; source directory retained; retry from scratch",
        ))
    }

    fn validate_parents(&self) -> Result<()> {
        self.guards.iter().try_for_each(Parents::validate)
    }

    pub(super) fn validate_directory(&self) -> Result<()> {
        self.validate_parents()?;
        safety::revalidate(
            self.source.as_ref().expect("native directory source"),
            false,
        )?;
        safety::revalidate(&self.destination_evidence()?, false)
    }

    fn retained_outcome(&self) -> Result<(Outcome, &'static str)> {
        if let Some(source) = &self.source {
            safety::revalidate(source, true)?;
        }
        let destination = self
            .destination
            .as_deref()
            .expect("native publication destination");
        let unchanged = safety::destination_matches(destination, self.previous.as_ref()).is_ok();
        self.cleanup()?;
        Ok((
            if unchanged {
                Outcome::Failed
            } else {
                Outcome::Changed
            },
            "Reconciled retained source; cleaned only owned staging; retry requires fresh checks",
        ))
    }

    fn committed_outcome(&self, operation: Operation) -> Result<Outcome> {
        if operation != Operation::Move {
            return Ok(Outcome::Completed);
        }
        let Some(source) = &self.source else {
            // Native publication failed before the operation could attempt remote removal.
            return Ok(Outcome::CopiedSourceRetained);
        };
        if safety::revalidate(source, !source.may_recurse()).is_ok() {
            return Ok(Outcome::CopiedSourceRetained);
        }
        Ok(if safety::existing(source.local_path())?.is_none() {
            Outcome::Completed
        } else {
            Outcome::Changed
        })
    }
}

/// Reinspect a stopped job under its retained claims; never reissue its mutations.
/// Missing or changed ownership evidence remains unknown and keeps claims quarantined.
pub fn reconcile(plan: &Plan, mut record: Record, cancel: &AtomicBool) -> Record {
    let mut pending: BTreeSet<_> = record
        .entries
        .iter()
        .filter(|entry| entry.outcome == Outcome::OutcomeUnknown)
        .filter_map(|entry| entry.source.as_local().map(Path::to_owned))
        .collect();
    for index in 0..record.entries.len() {
        let entry = &record.entries[index];
        if entry.outcome != Outcome::OutcomeUnknown {
            continue;
        }
        let Some(evidence) = entry.recovery.as_ref().and_then(Recovery::native) else {
            continue;
        };
        let path = evidence.source.as_ref().map(Entry::local_path);
        if waiting_on_children(evidence, &pending) {
            continue;
        }
        let result = crate::fs::check_cancelled(cancel)
            .map_err(Into::into)
            .and_then(|()| evidence.inspect(plan.operation));
        match result {
            Ok((outcome, detail)) => {
                if let Some(path) = path {
                    pending.remove(path);
                }
                let entry = &mut record.entries[index];
                entry.outcome = outcome;
                annotate(entry, detail);
            }
            Err(error) => {
                annotate(
                    &mut record.entries[index],
                    &format!("Reconciliation remains unknown: {}", error.detail),
                );
            }
        }
    }
    record
}

fn annotate(entry: &mut super::EntryResult, detail: &str) {
    if !entry.detail.ends_with(detail) {
        entry.detail = format!("{}; {detail}", entry.detail);
    }
}

fn waiting_on_children(evidence: &NativeRecovery, pending: &BTreeSet<PathBuf>) -> bool {
    let Some(source) = &evidence.source else {
        return false;
    };
    let source = source.local_path();
    evidence.staging.is_none()
        && pending
            .range(source.clone()..)
            .nth(1)
            .is_some_and(|path| path.starts_with(source))
}
