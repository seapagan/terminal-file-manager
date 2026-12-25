use super::{
    Decision, EntryResult, Event, Operation, OperationPath, Options, Outcome, Plan, Record, Stage,
};
use super::{
    safety::{self, Failure, Parents, Result},
    staging,
};
use crate::fs::{Entry, EntryKind};
use std::{
    cmp::Ordering as Age,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

/// Execute a frozen local transfer on a blocking worker. The caller must hold its claims.
/// Cancellation is acknowledged only after this function returns and owned cleanup finishes.
pub fn execute(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    notify: impl FnMut(Event) -> Decision,
) -> Record {
    if plan.sftp.is_some() {
        return super::queue::unsuccessful(plan, Outcome::Failed, "SFTP transfers are unavailable");
    }
    let mut refreshed;
    let plan = if plan.retrying {
        refreshed = plan.clone();
        if let Err(error) = refreshed.refresh_retry() {
            return super::queue::unsuccessful(plan, Outcome::Changed, &error.to_string());
        }
        &refreshed
    } else {
        plan
    };
    execute_ready(plan, options, cancel, notify)
}

fn execute_ready(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    mut notify: impl FnMut(Event) -> Decision,
) -> Record {
    if let Err(error) = plan.validate_directories() {
        return super::queue::unsuccessful(plan, error.outcome, &error.detail);
    }
    if !matches!(plan.operation, Operation::Copy | Operation::Move) {
        return super::mutations::execute(plan, cancel, &mut notify);
    }
    let mounts = match super::mounts::Mounts::capture(plan.operation) {
        Ok(mounts) => mounts,
        Err(error) => return super::queue::unsuccessful(plan, Outcome::Failed, &error.to_string()),
    };
    let mut worker = Worker {
        mounts,
        plan,
        options,
        cancel,
        notify: &mut notify,
        record: Record::default(),
        policies: Vec::new(),
    };
    worker.run();
    worker.record
}

mod directory;
pub(super) mod sftp;

struct Worker<'a, F> {
    mounts: super::mounts::Mounts,
    plan: &'a Plan,
    options: Options,
    cancel: &'a AtomicBool,
    notify: &'a mut F,
    record: Record,
    policies: Vec<((EntryKind, EntryKind), Decision)>,
}

impl<F: FnMut(Event) -> Decision> Worker<'_, F> {
    fn run(&mut self) {
        for entry in &self.plan.operands {
            let destination = self.plan.target(entry);
            self.entry(entry, destination.as_deref(), 0);
            if self.record.unresolved() || self.cancel.load(Ordering::Relaxed) {
                break;
            }
        }
    }

    fn entry(&mut self, source: &Entry, destination: Option<&Path>, depth: usize) -> bool {
        let mut result = EntryResult::new(source.local_path().clone().into(), source.kind);
        result.destination = destination.map(|path| path.to_owned().into());
        let outcome = self
            .perform(source, destination, depth, &mut result)
            .map_err(|error| directory::failure(&result, error, self.record.unresolved()));
        let complete = result.finish(outcome);
        if !matches!(
            result.outcome,
            Outcome::OutcomeUnknown | Outcome::CopiedSourceRetained
        ) {
            result.recovery = None;
        }
        self.record.entries.push(result);
        complete
    }

    fn perform(
        &mut self,
        source: &Entry,
        destination: Option<&Path>,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        let destination = self.prepare_destination(source, destination, depth)?;
        let Some((destination, previous)) = self.resolve(source, destination)? else {
            result.outcome = Outcome::Skipped;
            return Ok(());
        };
        result.destination = Some(destination.clone().into());
        compatible_replacement(source, previous.as_ref())?;
        if source.may_recurse() {
            return self.directory(source, &destination, previous.as_ref(), depth, result);
        }
        self.leaf(source, &destination, previous.as_ref(), result)?;
        Ok(())
    }

    fn prepare_destination<'a>(
        &self,
        source: &Entry,
        destination: Option<&'a Path>,
        depth: usize,
    ) -> Result<&'a Path> {
        self.check_cancel()?;
        prepare_source(source, depth)?;
        self.mounts.reject(source)?;
        let destination =
            destination.ok_or_else(|| super::plan::invalid("Destination required"))?;
        safety::reject_overlap(source, destination)?;
        Ok(destination)
    }

    fn resolve(
        &mut self,
        source: &Entry,
        destination: &Path,
    ) -> Result<Option<(PathBuf, Option<Entry>)>> {
        let Some(previous) = safety::existing(destination)? else {
            return Ok(Some((destination.into(), None)));
        };
        if source.may_recurse() && previous.may_recurse() {
            return Ok(Some((destination.into(), Some(previous))));
        }
        self.resolve_conflict(source, destination, previous)
    }

    fn resolve_conflict(
        &mut self,
        source: &Entry,
        destination: &Path,
        previous: Entry,
    ) -> Result<Option<(PathBuf, Option<Entry>)>> {
        let age = modified_order(source, &previous, Some);
        let decision = conflict_decision(
            &mut self.policies,
            self.notify,
            source,
            &previous,
            age.is_some(),
            None,
        );
        match apply_conflict(decision, age, self.cancel)? {
            Decision::Replace => Ok(Some((destination.into(), Some(previous)))),
            Decision::KeepBoth => Ok(Some((keep_both(destination)?, None))),
            _ => Ok(None),
        }
    }

    fn leaf(
        &mut self,
        source: &Entry,
        destination: &Path,
        previous: Option<&Entry>,
        result: &mut EntryResult,
    ) -> Result<()> {
        if !matches!(source.kind, EntryKind::File | EntryKind::Link) {
            return Err(super::plan::invalid(
                "Unsupported special/reparse entry; no stream opened",
            )
            .into());
        }
        let guards = [
            Parents::capture(source.local_path())?,
            Parents::capture(destination)?,
        ];
        let mut stage = staging::OwnedStage::create(
            destination,
            (source.kind == EntryKind::Link).then_some(source),
        )?;
        let transfer = self.staged(source, destination, previous, &mut stage, result, &guards);
        let mut evidence = stage.recovery(Some(source), destination, previous, guards.to_vec());
        evidence.committed = transfer.as_ref().ok().cloned();
        result.recovery = Some(super::Recovery::Native(Box::new(evidence)));
        let committed = stage.finish(transfer)?;
        result.report_compression(source, Some(&committed));
        if self.plan.operation == Operation::Move {
            let removal = self.remove_source(source, &committed, &guards);
            if let Err(error) = removal {
                result.source_removal_failed(error);
            }
        }
        Ok(())
    }

    fn staged(
        &mut self,
        source: &Entry,
        destination: &Path,
        previous: Option<&Entry>,
        stage: &mut staging::OwnedStage,
        result: &mut EntryResult,
        guards: &[Parents; 2],
    ) -> Result<Entry> {
        self.verify_stage(source, destination, stage, result)?;
        self.check_cancel()?;
        validate_guards(guards)?;
        safety::revalidate(source, true)?;
        safety::destination_matches(destination, previous)?;
        stage.commit(destination, previous.is_some())?;
        let committed = stage.committed(destination)?;
        (self.notify)(Event::native_progress(
            source.local_path(),
            destination,
            Stage::Committed,
            result.bytes,
        ));
        if let Err(error) = safety::revalidate(&committed, true) {
            result.outcome = Outcome::CopiedSourceRetained;
            return Err(Failure {
                outcome: Outcome::CopiedSourceRetained,
                detail: format!(
                    "Destination changed after commit; source retained: {}",
                    error.detail
                ),
            });
        }
        Ok(committed)
    }

    fn verify_stage(
        &mut self,
        source: &Entry,
        destination: &Path,
        stage: &mut staging::OwnedStage,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.claim_stage(stage)?;
        self.stage_payload(source, destination, stage, result)?;
        stage.seal()?;
        (self.notify)(Event::native_progress(
            source.local_path(),
            destination,
            Stage::Verified,
            result.bytes,
        ));
        Ok(())
    }

    fn claim_stage(&mut self, stage: &staging::OwnedStage) -> Result<()> {
        if matches!((self.notify)(stage.claim_event()), Decision::Cancel) {
            self.check_cancel()?;
            return Err(safety::changed(
                "Private staging claim refused; source retained",
            ));
        }
        Ok(())
    }

    fn stage_payload(
        &mut self,
        source: &Entry,
        destination: &Path,
        stage: &mut staging::OwnedStage,
        result: &mut EntryResult,
    ) -> Result<()> {
        if source.kind == EntryKind::File {
            let from = std::sync::Arc::new(OperationPath::Local(source.local_path().clone()));
            let to = std::sync::Arc::new(OperationPath::Local(destination.to_path_buf()));
            result.bytes = super::transfer::copy(
                source,
                stage.file.as_mut().expect("regular stage"),
                self.options,
                self.cancel,
                &mut |bytes| {
                    (self.notify)(Event::Progress {
                        source: from.clone(),
                        destination: to.clone(),
                        stage: Stage::Reading,
                        bytes,
                        estimate: None,
                    });
                },
            )?;
            result.checksum_verified = self.options.checksum;
        }
        Ok(())
    }

    fn remove_source(
        &mut self,
        source: &Entry,
        destination: &Entry,
        guards: &[Parents; 2],
    ) -> Result<()> {
        self.check_cancel()?;
        validate_guards(guards)?;
        safety::revalidate(source, true)?;
        safety::revalidate(destination, true)?;
        (self.notify)(Event::native_progress(
            source.local_path(),
            destination.local_path(),
            Stage::Removing,
            source.size.unwrap_or(0),
        ));
        self.check_cancel()?;
        validate_guards(guards)?;
        safety::revalidate(source, true)?;
        safety::revalidate(destination, true)?;
        safety::acknowledged_remove(source, staging::remove_leaf)?;
        Ok(())
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Job cancelled; completed destinations retained",
            )
            .into())
        } else {
            Ok(())
        }
    }
}

fn conflict_decision(
    policies: &mut Vec<((EntryKind, EntryKind), Decision)>,
    notify: &mut (impl FnMut(Event) -> Decision + ?Sized),
    source: &Entry,
    previous: &Entry,
    newer_available: bool,
    paths: Option<[&super::OperationPath; 2]>,
) -> Decision {
    let class = (source.kind, previous.kind);
    let decision = policies
        .iter()
        .find(|(key, _)| *key == class)
        .map(|(_, decision)| decision.clone())
        .unwrap_or_else(|| {
            notify(Event::Conflict {
                source: Box::new(source.clone()),
                destination: Box::new(previous.clone()),
                paths: paths.map(|paths| Box::new(paths.map(Clone::clone))),
                replace_available: true,
                newer_available,
            })
        });
    if let Decision::All(decision) = decision {
        policies.push((class, *decision.clone()));
        *decision
    } else {
        decision
    }
}

fn keep_both(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| super::plan::invalid("Missing destination name"))?;
    for number in 1..=10_000 {
        let mut name = name.to_owned();
        name.push(format!(" (copy {number})"));
        let candidate = path.with_file_name(name);
        if safety::existing(&candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    Err(super::plan::invalid("Keep-both namespace exhausted").into())
}

fn validate_guards(guards: &[Parents; 2]) -> Result<()> {
    for guard in guards {
        guard.validate()?;
    }
    Ok(())
}

fn prepare_source(source: &Entry, depth: usize) -> Result<()> {
    if depth > 128 {
        return Err(super::plan::invalid("Maximum recursion depth reached").into());
    }
    Parents::capture(source.local_path())?.validate()?;
    safety::revalidate(source, true)
}

fn modified_order<T: Ord>(
    source: &Entry,
    target: &Entry,
    normalize: impl Fn(std::time::SystemTime) -> Option<T>,
) -> Option<Age> {
    if source.kind != target.kind {
        return None;
    }
    Some(normalize(source.modified?)?.cmp(&normalize(target.modified?)?))
}

fn apply_conflict(decision: Decision, age: Option<Age>, cancel: &AtomicBool) -> Result<Decision> {
    if matches!(decision, Decision::Cancel) {
        cancel.store(true, Ordering::Relaxed);
    }
    crate::fs::check_cancelled(cancel)?;
    Ok(match decision {
        Decision::Newer if age == Some(Age::Greater) => Decision::Replace,
        Decision::Newer => Decision::Skip,
        other => other,
    })
}

fn compatible_replacement(source: &Entry, previous: Option<&Entry>) -> Result<()> {
    if previous.is_some_and(|target| source.may_recurse() != target.may_recurse()) {
        return Err(super::plan::invalid(
            "File/directory replacement unsupported; choose Keep both or Skip",
        )
        .into());
    }
    Ok(())
}
