//! Verified leaf payloads on the dedicated operation queue thread.

use super::{Endpoints, Worker, cancellable};
use crate::fs::remote::same_named_entry;
use crate::{
    fs::{self, Entry, EntryKind},
    operations::{
        Decision, EntryResult, Event, OperationPath, Outcome, Recovery, SftpPath, SftpRecovery,
        SftpRecoveryPhase, Stage,
        safety::{self, Failure},
        staging::OwnedStage,
    },
    ssh::{
        PayloadProgress, SftpCommit, SftpMutation, SftpReceipt, SftpRequest, SftpStage,
        SftpStageFailure, SftpStageOptions, SftpWriterState,
    },
};
use russh_sftp::protocol::{FileAttributes, FileType};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, FileTimes},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    pin::Pin,
    sync::atomic::AtomicBool,
    task::{Context, Poll},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::oneshot,
};

const CHUNK: usize = 64 * 1024;

pub(super) mod download;
mod publication;
pub(super) mod same_endpoint;
pub(super) mod transport;
pub(super) mod upload;
use transport::{JobContext, Transport, UploadStage};

#[cfg(test)]
pub(super) mod tests;
pub(super) use download::download;
pub(super) use upload::upload;

fn progress(worker: &mut impl JobContext, result: &EntryResult, stage: Stage) {
    worker.notify()(Event::Progress {
        source: result.source.clone().into(),
        destination: result
            .destination
            .clone()
            .expect("approved destination")
            .into(),
        stage,
        bytes: result.bytes,
        estimate: None,
    });
}

fn transfer_progress<'a>(
    notify: &'a mut dyn FnMut(Event) -> Decision,
    result: &EntryResult,
    size: u64,
) -> impl FnMut(PayloadProgress) + use<'a> {
    let source = std::sync::Arc::new(result.source.clone());
    let destination =
        std::sync::Arc::new(result.destination.clone().expect("approved destination"));
    let mut first = None;
    let mut last: Option<Instant> = None;
    move |update| {
        let now = Instant::now();
        let (stage, bytes, estimate) = match update {
            PayloadProgress::Verifying(bytes) => (Stage::Verifying, bytes, None),
            PayloadProgress::Acknowledged(bytes) => {
                if bytes < size && last.is_some_and(|at| now - at < Duration::from_millis(100)) {
                    return;
                }
                let (at, initial) = *first.get_or_insert((now, bytes));
                (
                    Stage::Transferring,
                    bytes,
                    transfer_estimate(now - at, initial, bytes, size),
                )
            }
        };
        last = Some(now);
        notify(Event::Progress {
            source: source.clone(),
            destination: destination.clone(),
            stage,
            bytes,
            estimate,
        });
    }
}

fn transfer_estimate(
    elapsed: Duration,
    initial: u64,
    bytes: u64,
    size: u64,
) -> Option<crate::operations::TransferEstimate> {
    if elapsed < Duration::from_millis(100) || bytes <= initial || bytes >= size {
        return None;
    }
    let bytes_per_second = (bytes - initial) as f64 / elapsed.as_secs_f64();
    Some(crate::operations::TransferEstimate {
        bytes_per_second,
        seconds_remaining: (size - bytes) as f64 / bytes_per_second,
    })
}

pub(super) fn sftp_time(time: std::time::SystemTime) -> Option<u32> {
    time.duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs()
        .try_into()
        .ok()
}

pub(super) fn writer_failure(
    worker: &mut impl JobContext,
    primary: SftpMutation,
    receipt: &SftpReceipt,
) -> Failure {
    let mut failure = classify_remote_mutation(worker, primary);
    for error in receipt.cleanup_errors.as_deref().into_iter().flatten() {
        let cleanup = worker.remote_error(io::Error::new(error.kind(), error.to_string()));
        failure.detail.push_str(" Writer cleanup: ");
        failure.detail.push_str(&cleanup.detail);
    }
    failure
}

pub(super) fn classify_remote_mutation(
    worker: &mut impl JobContext,
    error: SftpMutation,
) -> Failure {
    match error {
        SftpMutation::Failed(error)
            if matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::InvalidInput
            ) =>
        {
            safety::changed(&error.to_string())
        }
        SftpMutation::Failed(error) => worker.remote_error(error),
        error => mutation_failure(error),
    }
}

fn mutation_failure(error: SftpMutation) -> Failure {
    match error {
        SftpMutation::Failed(error) => error.into(),
        SftpMutation::OutcomeUnknown { operation, error } => {
            unknown(format!("{operation} acknowledgement unresolved. {error}"))
        }
    }
}

fn unknown(detail: String) -> Failure {
    Failure {
        outcome: Outcome::OutcomeUnknown,
        detail,
    }
}

fn committed_changed() -> Failure {
    Failure {
        outcome: Outcome::CopiedSourceRetained,
        detail: "Destination changed after acknowledged publication. Source retained.".into(),
    }
}

fn unsupported(message: &'static str) -> Failure {
    io::Error::new(io::ErrorKind::Unsupported, message).into()
}

fn source_observation_error(
    worker: &mut impl JobContext,
    result: &mut EntryResult,
    error: io::Error,
) -> Failure {
    if error.kind() == io::ErrorKind::NotFound {
        // A vanished source settles this entry; it is not a possible destination collision.
        result.outcome = Outcome::Changed;
        safety::changed("Approved SFTP source is no longer present")
    } else {
        worker.remote_error(error)
    }
}

async fn check_remote_parents(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
) -> safety::Result<()> {
    cancellable(worker.cancel(), |cancelled| {
        transport.check_source_parents(source, cancelled)
    })
    .await
    .map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            safety::changed("Remote transfer ancestor is no longer a directory")
        } else {
            worker.remote_error(error)
        }
    })
}

// These adapters run on the dedicated queue thread that owns block_on. Each
// poll does at most one bounded native I/O operation and holds no buffered data.

fn require_link_checksum_supported(worker: &impl JobContext) -> safety::Result<()> {
    if worker.checksum() {
        return Err(unsupported(
            "Independent SHA-256 verification is unavailable for symlinks",
        ));
    }
    Ok(())
}
