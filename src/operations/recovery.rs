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
pub use remote::{SftpRecovery, SftpRecoveryPhase};

/// Backend-specific evidence retained by the existing job record.
#[derive(Clone, Debug)]
pub enum Recovery {
    Native(Box<NativeRecovery>),
    Sftp(Box<SftpRecovery>),
}

impl Recovery {
    pub fn staging_path(&self) -> Option<&Path> {
        self.native()?.staging_path()
    }

    pub(super) fn native(&self) -> Option<&NativeRecovery> {
        match self {
            Self::Native(evidence) => Some(evidence),
            Self::Sftp(_) => None,
        }
    }

    pub(super) fn native_mut(&mut self) -> Option<&mut NativeRecovery> {
        match self {
            Self::Native(evidence) => Some(evidence),
            Self::Sftp(_) => None,
        }
    }
}

pub(crate) use remote::write_exit_report;
pub(super) use remote::{inspect_sftp, unresolved_sftp};

/// Exact ownership evidence survives uncertain cleanup; display text is never parsed as a path.
#[derive(Clone, Debug)]
pub struct NativeRecovery {
    pub(super) source: Entry,
    pub(super) destination: PathBuf,
    pub(super) previous: Option<Entry>,
    pub(super) committed: Option<Entry>,
    pub(super) staging: Option<Staging>,
    pub(super) guards: [Parents; 2],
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
            source: source.clone(),
            destination: target.local_path().clone(),
            previous: None,
            committed: Some(target.clone()),
            staging: None,
            guards: guards.clone(),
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
            expected.path = Some(self.destination.clone());
            return Ok(expected);
        }
        Err(safety::changed(
            "Committed destination identity unavailable",
        ))
    }

    fn inspect(&self, operation: Operation) -> Result<(Outcome, &'static str)> {
        for guard in &self.guards {
            guard.validate()?;
        }
        let destination = self.destination_evidence()?;
        if self.staging.is_none() {
            return self.directory_outcome();
        }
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

    pub(super) fn validate_directory(&self) -> Result<()> {
        for guard in &self.guards {
            guard.validate()?;
        }
        safety::revalidate(&self.source, false)?;
        safety::revalidate(&self.destination_evidence()?, false)
    }

    fn retained_outcome(&self) -> Result<(Outcome, &'static str)> {
        safety::revalidate(&self.source, true)?;
        let unchanged =
            safety::destination_matches(&self.destination, self.previous.as_ref()).is_ok();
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
        if safety::revalidate(&self.source, true).is_ok() {
            return Ok(Outcome::CopiedSourceRetained);
        }
        Ok(if safety::existing(self.source.local_path())?.is_none() {
            Outcome::Completed
        } else {
            Outcome::Changed
        })
    }
}

/// Reinspect a stopped job under its retained claims; never reissue its mutations.
/// Missing or changed ownership evidence remains unknown and keeps claims quarantined.
pub fn reconcile(plan: &Plan, mut record: Record, cancel: &AtomicBool) -> Record {
    if plan.sftp.is_some() {
        return record;
    }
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
        let (Some(evidence), Some(path)) = (
            entry.recovery.as_ref().and_then(Recovery::native),
            entry.source.as_local(),
        ) else {
            continue;
        };
        if waiting_on_children(evidence, &pending) {
            continue;
        }
        let result = crate::fs::check_cancelled(cancel)
            .map_err(Into::into)
            .and_then(|()| evidence.inspect(plan.operation));
        match result {
            Ok((outcome, detail)) => {
                pending.remove(path);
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
    evidence.staging.is_none()
        && pending
            .range(evidence.source.local_path().clone()..)
            .nth(1)
            .is_some_and(|path| path.starts_with(evidence.source.local_path()))
}
