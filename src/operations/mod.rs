//! Local mutations share frozen operands and one path coordinator.
mod backend;
pub use backend::{OperationPath, SftpApproval, SftpPath, SftpRoute};
mod execute;
mod job_summary;
mod locks;
mod model;
pub use job_summary::JobSummary;
mod mounts;
mod mutations;
mod preview;
mod recovery;
pub(crate) use model::ReportPublication;
pub use model::{Dialog, Intent, Job, JobState, OperationDialog, PendingConflict, State};
pub(crate) use model::{counts_summary, summary};
pub use recovery::{Recovery, RecoveryInspection, SftpRecovery, SftpRecoveryPhase, reconcile};
pub(crate) use recovery::{exit_report_jobs, visit_evidence, write_exit_report};
mod queue;
pub use preview::Preview;
#[cfg(test)]
pub(crate) use queue::tests::Driver as QueueTestDriver;
#[cfg(test)]
pub(crate) use queue::tests::native_claim_equivalence;
pub use queue::{Queue, Update};
mod plan;
mod results;
mod safety;
mod staging;
mod transfer;
/// Native Trash boundaries; Linux is restricted to validated same-filesystem rename.
pub mod trash;
pub use execute::execute;
#[cfg(all(test, windows))]
pub(crate) use execute::sftp::native_compressed_upload;
#[cfg(test)]
pub(crate) use execute::sftp::{native_case_only_rename, native_recursive_collision};
pub use locks::Coordinator;
pub use plan::{Operation, Plan};
pub(crate) use results::destination_name_error;
pub use results::{
    Decision, EntryResult, Event, Options, Outcome, Record, RetryDirectory, Stage,
    TransferEstimate, TrashResult,
};

// Existing operation callers share the application notification vocabulary.
pub use crate::notifications::{Notice, Severity as NoticeSeverity};

/// Default number of concurrently active operation workers.
pub const DEFAULT_CONCURRENCY: std::num::NonZeroUsize = std::num::NonZeroUsize::new(2).unwrap();
