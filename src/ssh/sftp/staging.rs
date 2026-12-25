//! Exclusive SFTP staging and acknowledgement tracking.
mod copy;
#[cfg(test)]
pub(crate) use copy::copy_peer;
mod guards;
mod link;
#[path = "mutation.rs"]
mod mutation;
#[cfg(test)]
#[path = "staging/tests/native_characterization.rs"]
mod native_characterization;
mod publication;
#[cfg(test)]
mod stamp_tests;
pub(crate) use mutation::{SftpTrashFailure, SftpTrashPhase, SftpTrashRequest};
pub use publication::{SftpPublication, SftpPublicationFailure};
mod receipt;
mod relay;
mod writer;
use super::{
    CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, Session, Work, interrupted, payload, sftp_error,
    timed_out, timeout,
};
use crate::fs::remote::same_named_entry as same_stage;
pub(crate) use receipt::PayloadProgress;
use receipt::{Pending, ProgressObserver, WriterProgress};
pub use receipt::{SftpReceipt, SftpRequest, SftpRequestIssue, SftpWriteRange};
use russh_sftp::{
    client::{Config, RawSftpSession, error::Error, rawsession::Limits},
    extensions,
    protocol::{FileAttributes, FileType, OpenFlags, SftpHandle, SftpString, StatusCode, Version},
};
use sha2::{Digest, Sha256};
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::oneshot,
};
use writer::{seal_writer, write_owned_stage};

// Packet length and type, request ID, handle and data lengths, and file offset.
const WRITE_OVERHEAD: u64 = 25;

/// A validated staging entry on the authenticated transport that created it.
pub struct SftpStage<'a> {
    session: &'a Session,
    path: SftpString,
    attributes: FileAttributes,
    verification: SftpVerification,
    guards: Option<guards::Destination>,
    link_target: Option<SftpString>,
}

/// Optional metadata and content verification for an upload.
#[derive(Clone, Copy, Debug, Default)]
pub struct SftpStageOptions {
    pub checksum: bool,
    pub mode: Option<u32>,
    pub times: Option<(u32, u32)>,
}

/// Observed payload, metadata, and durability verification for a file stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SftpVerification {
    pub checksum_verified: bool,
    pub metadata_supported: bool,
    pub file_synced: bool,
}

/// Explicit publication choices for an owned stage.
#[derive(Clone, Copy, Debug)]
pub enum SftpCommit {
    /// Publish to a new name, preferring a server-side no-clobber hardlink.
    Publish,
    /// Replace the guarded destination after explicit approval.
    Replace,
}

/// Failure evidence from a staging or publication operation.
#[derive(Debug)]
pub enum SftpMutation {
    /// A local precondition failed or the server rejected a request. Staging
    /// data can remain, including a partially written chunk.
    Failed(io::Error),
    /// A request could have executed without an acknowledgement. Reconcile
    /// the named paths before attempting another operation.
    OutcomeUnknown {
        operation: SftpRequest,
        error: io::Error,
    },
}

/// The last observed creation or writer state of an exclusive stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SftpWriterState {
    #[default]
    Absent,
    CreateUnconfirmed,
    Open,
    CloseUnconfirmed,
    Closed,
    /// The server acknowledged SYMLINK. No file handle was opened.
    LinkCreated,
}

/// Failure information retained even when an exclusive upload did not finish.
#[derive(Debug)]
pub struct SftpStageFailure {
    pub stage_removed: bool,
    pub receipt: SftpReceipt,
    pub path: SftpString,
    pub writer: SftpWriterState,
    pub acknowledged_bytes: u64,
    pub error: SftpMutation,
}

impl Session {
    /// Create a staging file exclusively at a caller-selected raw path.
    /// Writes are chunked and acknowledged. Success requires acknowledged
    /// CLOSE and matching LSTAT size and type. The stage is never auto-removed.
    /// Signal cancellation through the receiver and await the result to keep
    /// the status of in-flight requests.
    ///
    /// # Errors
    /// Reports a definite failure or an operation with unknown outcome.
    pub async fn stage_sftp(
        &self,
        path: &[u8],
        bytes: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpStage<'_>, SftpMutation> {
        self.stage_sftp_reader(path, bytes, bytes.len() as u64, cancelled)
            .await
            .map_err(|failure| failure.error)
    }

    /// Stream an exact-size source into an exclusive SFTP stage with a bounded write window.
    ///
    /// # Errors
    /// Reports source read or length failures, rejected requests and unknown outcomes.
    pub async fn stage_sftp_reader(
        &self,
        path: &[u8],
        source: impl AsyncRead + Unpin,
        size: u64,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        self.stage_sftp_verified(path, source, size, SftpStageOptions::default(), cancelled)
            .await
    }

    /// Stage a stream and preserve the result of explicitly requested verification.
    ///
    /// # Errors
    /// Returns the stage name, writer status and last acknowledged byte count on failure.
    pub async fn stage_sftp_verified(
        &self,
        path: &[u8],
        source: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        self.stage_upload(path, source, size, options, None, (cancelled, None))
            .await
    }

    /// Allocate and verify a private sibling of an approved destination.
    ///
    /// # Errors
    /// Returns exact stage and writer evidence when allocation or validation fails.
    pub async fn stage_sftp_destination(
        &self,
        destination: &[u8],
        source: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        let path = private_sibling(destination).map_err(|error| {
            copy::stage_failure(destination.into(), WriterProgress::default(), error)
        })?;
        self.stage_sftp_reserved(destination, &path, source, size, options, (cancelled, None))
            .await
    }

    pub(crate) async fn stage_sftp_reserved(
        &self,
        destination: &[u8],
        path: &[u8],
        source: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        control: (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        self.validate_mutation_path(destination)
            .map_err(|error| copy::stage_failure(path.into(), WriterProgress::default(), error))?;
        self.stage_upload(path, source, size, options, Some(destination), control)
            .await
    }

    async fn stage_upload(
        &self,
        path: &[u8],
        mut source: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        destination: Option<&[u8]>,
        control: (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        let path = SftpString::from(path);
        let (result, progress) = if let Err(error) = self.validate_mutation_path(path.as_bytes()) {
            (Err(error), WriterProgress::default())
        } else {
            self.sftp_mutation(control, async |sftp, version, limits, pending| {
                let guards = match destination {
                    Some(path) => Some(guards::Destination::capture(sftp, path).await?),
                    None => None,
                };
                let write = StageWrite {
                    size,
                    limits,
                    options,
                    sync: advertised(version, extensions::FSYNC),
                    verify_handle: guards.is_some(),
                };
                let parents = guards.as_ref().map(guards::Destination::parents);
                let seal = stage(sftp, &path, &mut source, write, parents, pending).await?;
                let verified = verify_stage(sftp, &path, write, seal).await;
                let (attributes, verification) =
                    pending.observed(SftpRequest::StageInspection, verified)?;
                if let Some(guards) = &guards {
                    guards.validate_parent(sftp).await?;
                }
                Ok((attributes, verification, guards))
            })
            .await
        };
        let (attributes, verification, guards) =
            result.map_err(|error| copy::stage_failure(path.clone(), progress, error))?;
        Ok(SftpStage {
            session: self,
            path,
            attributes,
            verification,
            guards,
            link_target: None,
        })
    }

    async fn sftp_mutation<T>(
        &self,
        (mut cancelled, report): (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
        work: impl AsyncFnOnce(
            &RawSftpSession,
            &Version,
            Limits,
            &mut Pending<'_>,
        ) -> Result<T, SftpMutation>,
    ) -> (Result<T, SftpMutation>, WriterProgress) {
        let opened = match self.acquire_sftp(Work::Bulk, &mut cancelled).await {
            Ok(opened) => opened,
            Err(error) => return (Err(SftpMutation::Failed(error)), WriterProgress::default()),
        };
        self.sftp_mutation_on(opened, (cancelled, report), work)
            .await
    }

    async fn sftp_mutation_on<T>(
        &self,
        opened: super::OpenedSession,
        (mut cancelled, report): (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
        work: impl AsyncFnOnce(
            &RawSftpSession,
            &Version,
            Limits,
            &mut Pending<'_>,
        ) -> Result<T, SftpMutation>,
    ) -> (Result<T, SftpMutation>, WriterProgress) {
        let stopping = AtomicBool::new(false);
        let mut report = report;
        let observer = report
            .as_mut()
            .map(|callback| &mut **callback as &mut dyn FnMut(PayloadProgress));
        let mut pending = Pending::new(&stopping, observer);
        let mut receipt = None;
        let transport = self
            .exchange_sftp(
                opened,
                Work::Bulk,
                false,
                (&mut cancelled, Some(&stopping)),
                async |stream| {
                    let mut sftp = RawSftpSession::new(stream);
                    let version = sftp
                        .init()
                        .await
                        .map_err(|e| sftp_error("SFTP initialization", e))?;
                    let limits = mutation_limits(&mut sftp, &version).await?;
                    receipt = Some(work(&sftp, &version, limits, &mut pending).await);
                    if let Some(writer) = pending.stage_to_close.take() {
                        // Cancellation or failure during cleanup must preserve the receipt.
                        let _ =
                            timeout(DISCONNECT_TIMEOUT, writer.finish(&sftp, &mut pending)).await;
                    }
                    let _ = sftp.close_session();
                    // The receipt is complete. The close task keeps sole-slot admission until
                    // the peer releases it, even after the cancelled job has returned.
                    crate::fs::check_cancelled(&stopping)
                },
            )
            .await;
        let result = receipt
            .unwrap_or_else(|| Err(pending.failure(transport.expect_err("missing SFTP receipt"))));
        (result, pending.progress)
    }
}

fn advertised(version: &Version, extension: &str) -> bool {
    version
        .extensions
        .get(extension)
        .is_some_and(|revision| revision == "1")
}

async fn mutation_limits(sftp: &mut RawSftpSession, version: &Version) -> io::Result<Limits> {
    if !advertised(version, extensions::LIMITS) {
        return Ok(Limits::default());
    }
    let limits = sftp
        .limits()
        .await
        .map(Limits::from)
        .map_err(|e| sftp_error("SFTP limits", e))?;
    sftp.set_limits(limits);
    Ok(limits)
}

fn write_chunk(limits: Limits, handle_len: usize) -> usize {
    let local_packet = u64::from(Config::default().max_packet_len);
    let packet = limits.packet_len.unwrap_or(local_packet).min(local_packet);
    packet
        .saturating_sub(WRITE_OVERHEAD + handle_len as u64)
        .min(limits.write_len.unwrap_or(payload::FALLBACK_CHUNK as u64))
        .min(payload::CHUNK as u64) as usize
}

#[derive(Clone, Copy)]
struct StageWrite {
    size: u64,
    limits: Limits,
    options: SftpStageOptions,
    sync: bool,
    verify_handle: bool,
}

struct Seal {
    verification: SftpVerification,
    attributes: Option<FileAttributes>,
}

async fn stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    source: &mut (impl AsyncRead + Unpin),
    write: StageWrite,
    parents: Option<&guards::Parents>,
    pending: &mut Pending<'_>,
) -> Result<Seal, SftpMutation> {
    write_owned_stage(
        sftp,
        path,
        (write.options.checksum, parents),
        pending,
        async |handle, pending| {
            let digest = write_stage(sftp, handle, source, write, pending).await?;
            pending.verifying();
            seal_writer(sftp, handle, write, digest.map(Digest::finalize), pending).await
        },
    )
    .await
}

async fn write_stage(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    source: &mut (impl AsyncRead + Unpin),
    write: StageWrite,
    pending: &mut Pending<'_>,
) -> Result<Option<Sha256>, SftpMutation> {
    let chunk_len = write_chunk(write.limits, handle.as_bytes().len());
    if chunk_len == 0 && write.size != 0 {
        return Err(invalid("SFTP packet limit leaves no room for write data"));
    }
    let mut digest = write.options.checksum.then(Sha256::new);
    while pending.progress.bytes < write.size {
        let lengths = payload::lengths(write.size - pending.progress.bytes, chunk_len);
        let mut chunks = lengths.map(|count| vec![0; count]);
        for chunk in &mut chunks {
            pending.check_stopping()?;
            source_request(source.read_exact(chunk)).await?;
            digest
                .iter_mut()
                .for_each(|digest| digest.update(chunk.as_slice()));
        }
        pending.write_window(sftp, handle, chunks).await?;
    }
    pending.check_stopping()?;
    require_source_end(source).await?;
    Ok(digest)
}

async fn require_source_end(source: &mut (impl AsyncRead + Unpin)) -> Result<(), SftpMutation> {
    if source_request(source.read(&mut [0])).await? != 0 {
        return Err(invalid("SFTP staging source exceeded its approved length"));
    }
    Ok(())
}

async fn source_request<T>(
    request: impl Future<Output = io::Result<T>>,
) -> Result<T, SftpMutation> {
    timeout(CONNECT_TIMEOUT, request)
        .await
        .map_err(|_| SftpMutation::Failed(timed_out("SFTP staging source read timed out")))?
        .map_err(SftpMutation::Failed)
}

async fn verify_stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    write: StageWrite,
    seal: Seal,
) -> Result<(FileAttributes, SftpVerification), SftpMutation> {
    let attrs = stage_attributes(sftp, path).await?;
    if attrs.file_type() != FileType::File || attrs.size != Some(write.size) {
        return Err(invalid("SFTP stage type or size could not be validated"));
    }
    if seal
        .attributes
        .as_ref()
        // FSTAT and LSTAT can project permission bits differently.
        .is_some_and(|opened| !same_stage_stamp(opened, &attrs))
    {
        return Err(invalid(
            "SFTP staging path differs from the file that was closed",
        ));
    }
    if seal.verification.metadata_supported {
        verify_attributes(&attrs, write.options)?;
    }
    Ok((attrs, seal.verification))
}

fn verify_attributes(
    attrs: &FileAttributes,
    options: SftpStageOptions,
) -> Result<(), SftpMutation> {
    if options
        .mode
        .is_some_and(|mode| attrs.permissions.map(|mode| mode & 0o777) != Some(mode & 0o777))
        || options
            .times
            .is_some_and(|(atime, mtime)| attrs.atime != Some(atime) || attrs.mtime != Some(mtime))
    {
        return Err(invalid("SFTP stage metadata did not match the request"));
    }
    Ok(())
}

async fn stage_attributes(
    sftp: &RawSftpSession,
    path: &SftpString,
) -> Result<FileAttributes, SftpMutation> {
    timeout(CONNECT_TIMEOUT, sftp.lstat(path.clone()))
        .await
        .map_err(|_| {
            SftpMutation::Failed(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("SFTP stage validation LSTAT {path:?} timed out"),
            ))
        })?
        .map(|response| response.attrs)
        .map_err(|error| {
            SftpMutation::Failed(sftp_error(
                &format!("SFTP stage validation LSTAT {path:?}"),
                error,
            ))
        })
}

fn same_stage_stamp(expected: &FileAttributes, actual: &FileAttributes) -> bool {
    // Atime can change when the stage is read back for checksum verification.
    expected.file_type() == actual.file_type()
        && expected.size == actual.size
        && expected.mtime == actual.mtime
        && expected.uid == actual.uid
        && expected.gid == actual.gid
}

fn same_read_handle(named: &FileAttributes, handle: &FileAttributes, win32: bool) -> bool {
    same_stage(named, handle)
        // Win32 OpenSSH's read FSTAT projects a regular file as 0666.
        || (win32 && handle.permissions == Some(0o100666) && same_stage_stamp(named, handle))
}

impl Session {
    fn validate_mutation_path(&self, path: &[u8]) -> Result<(), SftpMutation> {
        parent(path)?;
        if !self.is_win32_openssh() {
            return Ok(());
        }
        for (index, component) in path[1..].split(|&byte| byte == b'/').enumerate() {
            if index == 0
                && matches!(component, [drive, b':'] if drive.is_ascii_alphabetic())
                && path.len() > 4
            {
                continue;
            }
            let name = std::str::from_utf8(component)
                .map_err(|_| invalid("Win32 OpenSSH requires Unicode path components"))?;
            if let Some(error) = crate::fs::win32_name_error(name) {
                return Err(invalid(error));
            }
        }
        Ok(())
    }
}

fn parent(path: &[u8]) -> Result<&[u8], SftpMutation> {
    let Some(parent_end) = path.iter().rposition(|&byte| byte == b'/') else {
        return Err(invalid("SFTP staging requires an absolute file path"));
    };
    if path.starts_with(b"/")
        && !path.contains(&0)
        && path[1..]
            .split(|byte| *byte == b'/')
            .all(|part| !matches!(part, b"" | b"." | b".."))
    {
        Ok(&path[..=parent_end])
    } else {
        Err(invalid("SFTP staging requires an absolute file path"))
    }
}

pub(crate) fn private_sibling(destination: &[u8]) -> Result<Vec<u8>, SftpMutation> {
    let parent = parent(destination)?;
    let name = private_sibling_name(".tfm-stage-")?;
    Ok([parent, name.as_bytes()].concat())
}

pub(crate) fn private_sibling_name(prefix: &str) -> Result<String, SftpMutation> {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::fmt::Write;

    let mut nonce = [0; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| SftpMutation::Failed(io::Error::other("SFTP stage randomness unavailable")))?;
    let mut name = String::from(prefix);
    for byte in nonce {
        write!(name, "{byte:02x}").expect("formatting a stage name into a string");
    }
    Ok(name)
}

fn invalid(message: &'static str) -> SftpMutation {
    SftpMutation::Failed(io::Error::new(io::ErrorKind::InvalidInput, message))
}
