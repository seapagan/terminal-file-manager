//! Verified leaf payloads on the dedicated operation queue thread.

use super::{Endpoints, Worker, cancellable};
use crate::fs::remote::same_named_entry;
use crate::{
    fs::{self, Entry, EntryKind},
    operations::{
        Decision, EntryResult, Event, OperationPath, Outcome, Recovery, SftpPath, SftpRecovery,
        SftpRecoveryPhase, Stage,
        safety::{self, Failure},
        staging::{self, OwnedStage},
    },
    ssh::{
        SftpCommit, SftpMutation, SftpReceipt, SftpRequest, SftpStage, SftpStageFailure,
        SftpStageOptions, SftpWriterState,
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
    time::{Duration, SystemTime},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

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
    worker.notify()(Event::SftpProgress {
        source: result.source.clone(),
        destination: result.destination.clone().expect("approved destination"),
        stage,
        bytes: result.bytes,
    });
}

fn reading_progress<'a>(
    notify: &'a mut dyn FnMut(Event) -> Decision,
    result: &EntryResult,
) -> impl FnMut(u64) + use<'a> {
    let source = result.source.clone();
    let destination = result.destination.clone().expect("approved destination");
    move |bytes| {
        notify(Event::SftpProgress {
            source: source.clone(),
            destination: destination.clone(),
            stage: Stage::Reading,
            bytes,
        });
    }
}

pub(super) fn note(result: &mut EntryResult, detail: &str) {
    if !result.detail.is_empty() {
        result.detail.push(' ');
    }
    result.detail.push_str(detail);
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

async fn check_remote_parents(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
) -> safety::Result<()> {
    transport
        .check_source_parents(source)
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
