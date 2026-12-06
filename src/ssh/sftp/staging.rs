//! Exclusive SFTP staging and acknowledgement tracking.
use super::{DISCONNECT_TIMEOUT, Session, Work, sftp_error, timeout};
use russh_sftp::{
    client::{Config, RawSftpSession, error::Error, rawsession::Limits},
    extensions,
    protocol::{FileAttributes, FileType, OpenFlags, SftpHandle, SftpString, StatusCode, Version},
};
use std::io;
use tokio::sync::oneshot;

const CHUNK: usize = 16 * 1024;
// Packet length and type, request ID, handle and data lengths, and file offset.
const WRITE_OVERHEAD: u64 = 25;

/// A validated staging file on the authenticated transport that created it.
pub struct SftpStage<'a> {
    session: &'a Session,
    path: SftpString,
    size: u64,
}

/// Explicit publication choices for an owned stage.
#[derive(Clone, Copy, Debug)]
pub enum SftpCommit {
    /// Publish using the server's hardlink extension. The stage name remains.
    Publish,
    /// Replace using the server's POSIX rename extension.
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
        operation: &'static str,
        error: io::Error,
    },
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
        parent(path)?;
        let path = SftpString::from(path);
        let size = bytes.len() as u64;
        self.sftp_mutation(cancelled, async |sftp, _, limits, pending| {
            stage(sftp, &path, bytes, limits, pending).await?;
            validate(sftp, &path, size).await
        })
        .await?;
        Ok(SftpStage {
            session: self,
            path,
            size,
        })
    }

    async fn sftp_mutation<T>(
        &self,
        mut cancelled: Option<oneshot::Receiver<()>>,
        work: impl AsyncFnOnce(
            &RawSftpSession,
            &Version,
            Limits,
            &mut Pending,
        ) -> Result<T, SftpMutation>,
    ) -> Result<T, SftpMutation> {
        let mut pending = Pending::default();
        let mut receipt = None;
        let transport = self
            .with_sftp_stream(Work::Browse, &mut cancelled, false, async |stream| {
                let mut sftp = RawSftpSession::new(stream);
                let version = sftp
                    .init()
                    .await
                    .map_err(|e| sftp_error("SFTP initialization", e))?;
                let limits = mutation_limits(&mut sftp, &version).await?;
                receipt = Some(work(&sftp, &version, limits, &mut pending).await);
                if let Some(handle) = pending.stage_to_close.take() {
                    // Cancellation or failure during cleanup must preserve the receipt.
                    let _ = timeout(DISCONNECT_TIMEOUT, sftp.close(handle)).await;
                }
                let _ = sftp.close_session();
                Ok(())
            })
            .await;
        receipt
            .unwrap_or_else(|| Err(pending.failure(transport.expect_err("missing SFTP receipt"))))
    }
}

impl SftpStage<'_> {
    /// Publish a validated stage beside its staging path. The caller remains
    /// responsible for the directory namespace and conflict policy. Neither
    /// extension tests identity and renames in one conditional operation.
    /// Signal cancellation through the receiver and await the receipt.
    ///
    /// # Errors
    /// Reports unsupported extensions, validation errors, rejected requests,
    /// or an unknown outcome. No fallback write or rename is attempted.
    pub async fn commit(
        self,
        destination: &[u8],
        mode: SftpCommit,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        if parent(self.path.as_bytes())? != parent(destination)?
            || self.path.as_bytes() == destination
        {
            return Err(invalid(
                "SFTP stage and destination must be distinct siblings",
            ));
        }
        self.session
            .sftp_mutation(cancelled, async |sftp, version, _, pending| {
                let extension = match mode {
                    SftpCommit::Publish => extensions::HARDLINK,
                    SftpCommit::Replace => extensions::POSIX_RENAME,
                };
                if !advertised(version, extension) {
                    return Err(SftpMutation::Failed(io::Error::new(
                        io::ErrorKind::Unsupported,
                        extension,
                    )));
                }
                validate(sftp, &self.path, self.size).await?;
                let destination = SftpString::from(destination);
                let status = match mode {
                    SftpCommit::Publish => {
                        pending
                            .request("SFTP publish", sftp.hardlink(self.path, destination))
                            .await
                    }
                    SftpCommit::Replace => {
                        pending
                            .request("SFTP replace", sftp.posix_rename(self.path, destination))
                            .await
                    }
                };
                status.map(|_| ())
            })
            .await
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
    let payload = packet.saturating_sub(WRITE_OVERHEAD + handle_len as u64);
    payload
        .min(limits.write_len.unwrap_or(CHUNK as u64))
        .min(CHUNK as u64) as usize
}

async fn stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    bytes: &[u8],
    limits: Limits,
    pending: &mut Pending,
) -> Result<(), SftpMutation> {
    let handle = pending
        .request(
            "SFTP exclusive open",
            sftp.open(
                path.clone(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes {
                    permissions: Some(0o600),
                    ..Default::default()
                },
            ),
        )
        .await?
        .handle;
    if let Err(error) = write_stage(sftp, &handle, bytes, limits, pending).await {
        pending.stage_to_close = Some(handle);
        return Err(error);
    }
    pending
        .request("SFTP file close", sftp.close(handle))
        .await?;
    Ok(())
}

async fn write_stage(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    bytes: &[u8],
    limits: Limits,
    pending: &mut Pending,
) -> Result<(), SftpMutation> {
    let chunk_len = write_chunk(limits, handle.as_bytes().len());
    if chunk_len == 0 && !bytes.is_empty() {
        return Err(invalid("SFTP packet limit leaves no room for write data"));
    }
    let mut offset = 0;
    for chunk in bytes.chunks(chunk_len.max(1)) {
        pending
            .request("SFTP write", sftp.write(handle, offset, chunk.to_vec()))
            .await?;
        offset += chunk.len() as u64;
    }
    Ok(())
}

async fn validate(sftp: &RawSftpSession, path: &SftpString, size: u64) -> Result<(), SftpMutation> {
    let attrs = sftp
        .lstat(path.clone())
        .await
        .map_err(|e| SftpMutation::Failed(sftp_error("SFTP stage validation", e)))?
        .attrs;
    if attrs.file_type() == FileType::File && attrs.size == Some(size) {
        Ok(())
    } else {
        Err(invalid("SFTP stage type or size could not be validated"))
    }
}

fn parent(path: &[u8]) -> Result<&[u8], SftpMutation> {
    let Some(parent_end) = path.iter().rposition(|&byte| byte == b'/') else {
        return Err(invalid("SFTP staging requires an absolute file path"));
    };
    let leaf = &path[(parent_end + 1)..];
    if path.starts_with(b"/") && !path.contains(&0) && !matches!(leaf, b"" | b"." | b"..") {
        Ok(&path[..=parent_end])
    } else {
        Err(invalid("SFTP staging requires an absolute file path"))
    }
}

fn invalid(message: &'static str) -> SftpMutation {
    SftpMutation::Failed(io::Error::new(io::ErrorKind::InvalidInput, message))
}

#[derive(Default)]
struct Pending {
    operation: Option<&'static str>,
    stage_to_close: Option<SftpHandle>,
}

impl Pending {
    async fn request<T>(
        &mut self,
        operation: &'static str,
        request: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, SftpMutation> {
        self.operation = Some(operation);
        match request.await {
            Ok(value) => {
                self.operation = None;
                Ok(value)
            }
            Err(error) => {
                if rejected(&error) {
                    self.operation = None;
                }
                Err(self.failure(sftp_error(operation, error)))
            }
        }
    }

    fn failure(&self, error: io::Error) -> SftpMutation {
        match self.operation {
            Some(operation) => SftpMutation::OutcomeUnknown { operation, error },
            None => SftpMutation::Failed(error),
        }
    }
}

fn rejected(error: &Error) -> bool {
    matches!(error, Error::Limited(_))
        || matches!(error, Error::Status(status)
            if !matches!(status.status_code, StatusCode::NoConnection | StatusCode::ConnectionLost))
}
