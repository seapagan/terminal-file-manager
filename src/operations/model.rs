use super::{Decision, Event, Options, Outcome, Plan, Record};
use std::{collections::VecDeque, path::PathBuf, sync::mpsc::SyncSender, time::SystemTime};

/// Pure UI intents; the browser bridge submits them to the worker coordinator.
pub enum Intent {
    Submit(Plan, Options),
    Preview(Plan),
    Cancel(u64),
    Retry(u64),
    Reconcile(u64),
    SubmitRetry(Plan, Options, u64),
}

pub enum Dialog {
    Operation(Box<OperationDialog>),
    TransferRetry { plan: Box<Plan>, parent: u64 },
    Exit { save: bool },
    SftpExit { save: bool },
    IncidentExit { save: bool, typed: String },
}

pub struct OperationDialog {
    pub editors: [crate::editor::Editor; 2],
    pub plan: Plan,
    pub pane: usize,
    pub base: PathBuf,
    pub native_target: PathBuf,
    pub text: String,
    pub incoming: String,
    pub edited: bool,
    pub field: usize,
    pub options: Options,
    pub ready: bool,
    pub preview_id: Option<u64>,
    pub track_scope: bool,
    pub retry_of: Option<u64>,
    pub error: Option<String>,
    /// Reason returned by read-only qualification for this SSH Trash review.
    pub trash_unavailable: Option<String>,
}

impl OperationDialog {
    /// Pure syntax check shared by the form and its submit guard; no filesystem reads.
    pub fn name_valid(&self) -> bool {
        self.name_error().is_none()
    }

    pub fn name_error(&self) -> Option<&'static str> {
        if self.plan.operation == super::Operation::CreateFile {
            return super::plan::file_name_error(std::ffi::OsStr::new(&self.text));
        }
        use std::path::{Component, Path};
        let path = Path::new(&self.text);
        let valid = !self.text.contains('\0')
            && !self.text.contains(std::path::is_separator)
            && path.components().count() == 1
            && matches!(path.components().next(), Some(Component::Normal(_)));
        (!valid)
            .then_some("Enter one directory name without path separators, NUL, or dot components")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobState {
    Queued,
    Running,
    Completed,
    Skipped,
    Failed,
    Critical,
    Partial,
    Cancelled,
    Unknown,
}

pub struct Job {
    /// Derived by `finish`; unfinalized/synthetic jobs may leave this absent.
    pub presentation: Option<super::JobSummary>,
    /// Cached by `finish`; rendering never clones a plan or scans recursive results.
    pub retry_eligible: bool,
    pub id: u64,
    pub plan: Plan,
    pub options: Options,
    pub state: JobState,
    pub record: Option<std::sync::Arc<Record>>,
    pub progress: Option<Event>,
    pub started: SystemTime,
    pub finished: Option<SystemTime>,
    pub retry_of: Option<u64>,
}

impl Job {
    pub fn active(&self) -> bool {
        matches!(self.state, JobState::Queued | JobState::Running)
    }
    /// Retry remains an explicit fresh attempt; the plan revalidates its frozen identities.
    pub fn can_retry(&self) -> bool {
        !matches!(
            self.state,
            JobState::Queued | JobState::Running | JobState::Unknown | JobState::Critical
        ) && self.retry_eligible
    }
    /// A stopped job can inspect retained recovery evidence.
    pub fn can_reconcile(&self) -> bool {
        !self.active()
            && self.presentation.as_ref().map_or_else(
                || self.record.as_deref().is_some_and(Record::reconcilable),
                |summary| summary.reconcilable,
            )
    }
    pub fn finish(&mut self, record: Record, now: SystemTime) {
        self.retry_eligible = self.plan.retry_eligibility(&record).is_ok();
        self.finished.get_or_insert(now);
        self.state = finished_state(&record);
        self.record = Some(record.into());
        self.presentation = None;
        self.presentation = Some(super::JobSummary::new(self));
    }
}

fn finished_state(record: &Record) -> JobState {
    let has = |outcome| record.entries.iter().any(|entry| entry.outcome == outcome);
    for (outcome, state) in [
        (Outcome::SafetyIncident, JobState::Critical),
        (Outcome::OutcomeUnknown, JobState::Unknown),
        (Outcome::Cancelled, JobState::Cancelled),
    ] {
        if has(outcome) {
            return state;
        }
    }
    if has(Outcome::CopiedSourceRetained) {
        return JobState::Partial;
    }
    let completed = record
        .entries
        .iter()
        .any(|entry| entry.outcome.successful());
    if has(Outcome::Failed) || has(Outcome::Changed) {
        return if completed {
            JobState::Partial
        } else {
            JobState::Failed
        };
    }
    if has(Outcome::Skipped) || record.entries.is_empty() {
        return if completed {
            JobState::Partial
        } else {
            JobState::Skipped
        };
    }
    JobState::Completed
}

pub struct PendingConflict {
    pub id: u64,
    pub event: Event,
    pub reply: SyncSender<Decision>,
    pub all: bool,
    pub choice: usize,
}

/// Session-only operation state. Toast expiry never removes the job's result evidence.
#[derive(Default)]
pub struct State {
    pub incident_editor: crate::editor::Editor,
    pub dialog: Option<Dialog>,
    /// Linked Jobs temporarily owns input; the pending dialog and viewport survive.
    pub suspended_dialog: Option<Box<(Dialog, usize)>>,
    pub outbox: Vec<Intent>,
    pub history: Vec<Job>,
    pub conflicts: VecDeque<PendingConflict>,
    pub show_history: bool,
    /// Explicit forensic detail; each newly opened Jobs surface starts in Summary.
    pub jobs_evidence: bool,
    /// Monotonic animation frame; it carries no operation authority.
    pub preview_frame: u8,
    pub cursor: usize,
    pub scroll: usize,
    pub waiting_exit: Option<bool>,
    pub(crate) sftp_exit_report: Option<bool>,
    pub(crate) sftp_exit_publication: Option<ReportPublication>,
    pub(crate) sftp_exit_error: Option<String>,
    pub(crate) inspect_sftp_on_exit: bool,
    pub exit_snapshot: Option<crate::session::NavigationSession>,
    pub last_error: Option<String>,
}

pub(crate) struct ReportPublication {
    pub save_session: bool,
    pub result: tokio::sync::oneshot::Receiver<std::io::Result<PathBuf>>,
}

impl State {
    pub(crate) fn dialog_mut(&mut self) -> Option<&mut Dialog> {
        self.dialog.as_mut().or_else(|| {
            self.suspended_dialog
                .as_deref_mut()
                .map(|(dialog, _)| dialog)
        })
    }

    pub(crate) fn resume_dialog(&mut self) {
        if let Some(suspended) = self.suspended_dialog.take() {
            let (dialog, scroll) = *suspended;
            self.dialog = Some(dialog);
            self.scroll = scroll;
        }
    }

    pub fn active(&self) -> bool {
        self.history.iter().any(Job::active)
    }
    pub fn unresolved(&self) -> bool {
        self.history
            .iter()
            .any(|job| matches!(job.state, JobState::Unknown | JobState::Critical))
    }
    /// Irreversible native incidents retain their records until actual exit.
    pub fn incidents(&self) -> bool {
        self.history.iter().any(|job| {
            job.presentation.as_ref().map_or_else(
                || job.record.as_deref().is_some_and(Record::incident),
                |summary| summary.incident,
            )
        })
    }
    /// Ordinary uncertainty never receives the incident acknowledgement bypass.
    pub(crate) fn unknown_native(&self) -> bool {
        self.unknown_entries().any(|entry| {
            entry
                .recovery
                .as_ref()
                .and_then(super::Recovery::sftp)
                .is_none()
        })
    }

    pub(crate) fn unknown_entries(&self) -> impl Iterator<Item = &super::EntryResult> {
        self.history
            .iter()
            .filter_map(|job| job.record.as_ref())
            .flat_map(|record| &record.entries)
            .filter(|entry| entry.outcome == Outcome::OutcomeUnknown)
    }

    pub(crate) fn sftp_recovery_entries(&self) -> impl Iterator<Item = &super::EntryResult> {
        self.history
            .iter()
            .filter_map(|job| job.record.as_ref())
            .flat_map(|record| &record.entries)
            .filter(|entry| super::recovery::sftp_recovery_pending(entry))
    }

    pub(crate) fn needs_sftp_exit_report(&self) -> bool {
        self.sftp_recovery_entries().next().is_some()
    }

    pub(crate) fn can_save_sftp_report(&self) -> bool {
        !self.active() && !self.unknown_native() && self.needs_sftp_exit_report()
    }

    pub fn unknown(&self) -> bool {
        self.unknown_entries().next().is_some()
    }
}

pub(crate) fn summary(job: &Job) -> String {
    let summary = counts_summary(job);
    let Some(record) = job.record.as_ref().filter(|r| !r.incident()) else {
        return summary;
    };
    let groups = record.failure_groups();
    groups
        .iter()
        .find(|g| g.0 == Outcome::OutcomeUnknown)
        .or_else(|| groups.first())
        .map_or(summary.clone(), |(_, reason, _)| {
            format!("{reason} — {summary}")
        })
}

pub(crate) fn counts_summary(job: &Job) -> String {
    let Some(record) = &job.record else {
        return format!(
            "Job {}: {}",
            job.id,
            if job.state == JobState::Queued {
                "queued"
            } else {
                "running"
            }
        );
    };
    if record
        .entries
        .iter()
        .any(|entry| entry.outcome == Outcome::SafetyIncident)
    {
        return format!(
            "Job {}: CRITICAL SAFETY INCIDENT: Windows reported permanent deletion during Trash; stop and report",
            job.id
        );
    }
    let completed = completed(job, record);
    let mut parts = Vec::new();
    if !completed.is_empty() {
        parts.push(completed);
    }
    for (outcome, label) in [
        (Outcome::Skipped, "skipped"),
        (Outcome::Failed, "failed"),
        (Outcome::Changed, "changed"),
        (Outcome::Cancelled, "cancelled"),
        (Outcome::CopiedSourceRetained, "source retained"),
        (Outcome::OutcomeUnknown, "unknown"),
        #[cfg(any(windows, test))]
        (
            Outcome::PermanentlyDeleted,
            "permanently deleted (irreversible)",
        ),
    ] {
        let count = record
            .entries
            .iter()
            .filter(|entry| entry.outcome == outcome)
            .count();
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    format!("Job {}: {}", job.id, parts.join("; "))
}

fn completed(job: &Job, record: &Record) -> String {
    use super::Operation::*;
    let verb = completed_verb(job.plan.operation);
    if job.plan.operation == Trash {
        return trash_completed(record);
    }
    if job.plan.operation == Mkdir {
        return format!(
            "{} {verb}",
            noun(record.completed_directories(), "directory", "directories")
        );
    }
    if matches!(job.plan.operation, Rename | Permissions(_) | ReadOnly(_)) {
        return format!(
            "{} {verb}",
            noun(
                record
                    .entries
                    .iter()
                    .filter(|entry| entry.outcome == Outcome::Completed)
                    .count(),
                "entry",
                "entries"
            )
        );
    }
    let mut text = format!("{} {verb}", noun(record.completed_files(), "file", "files"));
    if record.completed_directories() > 0 {
        text.push_str(&format!(
            ", {} {verb}",
            noun(record.completed_directories(), "directory", "directories")
        ));
    }
    text
}

fn completed_verb(operation: super::Operation) -> &'static str {
    use super::Operation::*;
    match operation {
        Copy => "copied",
        Move => "moved",
        Mkdir | CreateFile => "created",
        Rename => "renamed",
        Trash => "trashed",
        Delete => "permanently deleted",
        _ => "updated",
    }
}

fn noun(number: usize, singular: &str, plural: &str) -> String {
    format!("{number} {}", if number == 1 { singular } else { plural })
}

fn trash_completed(record: &Record) -> String {
    let count = record
        .entries
        .iter()
        .filter(|entry| entry.outcome == Outcome::Completed)
        .count();
    #[cfg(any(windows, test))]
    if count == 0
        && record
            .entries
            .iter()
            .any(|entry| entry.outcome == Outcome::PermanentlyDeleted)
    {
        return String::new();
    }
    format!(
        "{} trashed (native top-level acknowledgements)",
        noun(count, "entry", "entries")
    )
}
