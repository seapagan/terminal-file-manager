use super::*;
use russh_sftp::client::rawsession::PendingWrite;
use std::{future::poll_fn, pin::Pin, task::Poll};

#[derive(Clone, Copy)]
pub(crate) enum PayloadProgress {
    Acknowledged(u64),
    Verifying(u64),
}

pub(super) type ProgressObserver<'a> = Option<&'a mut dyn FnMut(PayloadProgress)>;

/// Purpose of an SFTP request whose acknowledgement affects recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SftpRequest {
    Open,
    Write,
    CopyData,
    StageMetadata,
    Fsync,
    StageFstat,
    StageInspection,
    Checksum,
    Close,
    Symlink,
    StageRemove,
    Publish,
    Replace,
    PosixRename,
    Rename,
    Mkdir,
    Remove,
    Rmdir,
    Fsetstat,
    Setstat,
    Lsetstat,
    TrashMetadataRemove,
    InspectPublication,
    InspectTrash,
    InspectDirectory,
    InspectPermissions,
}

impl SftpRequest {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Open => "SFTP stage open",
            Self::Write => "SFTP write",
            Self::CopyData => "SFTP copy-data",
            Self::StageMetadata => "SFTP stage metadata",
            Self::Fsync => "SFTP fsync",
            Self::StageFstat => "SFTP stage FSTAT",
            Self::StageInspection => "SFTP stage inspection",
            Self::Checksum => "SFTP checksum readback",
            Self::Close => "SFTP file close",
            Self::Symlink => "SFTP SYMLINK",
            Self::StageRemove => "SFTP remove owned stage",
            Self::Publish => "SFTP publish",
            Self::Replace => "SFTP replace",
            Self::PosixRename => "SFTP POSIX rename",
            Self::Rename => "SFTP standard rename",
            Self::Mkdir => "SFTP MKDIR",
            Self::Remove => "SFTP REMOVE",
            Self::Rmdir => "SFTP RMDIR",
            Self::Fsetstat => "SFTP FSETSTAT",
            Self::Setstat => "SFTP SETSTAT",
            Self::Lsetstat => "SFTP LSETSTAT",
            Self::TrashMetadataRemove => "SFTP Trash metadata remove",
            Self::InspectPublication => "SFTP publication verification",
            Self::InspectTrash => "SFTP Trash pair verification after rename",
            Self::InspectDirectory => "SFTP MKDIR verification",
            Self::InspectPermissions => "SFTP chmod verification",
        }
    }

    pub(crate) fn observes(self) -> bool {
        matches!(
            self,
            Self::StageFstat
                | Self::StageInspection
                | Self::Checksum
                | Self::InspectPublication
                | Self::InspectTrash
                | Self::InspectDirectory
                | Self::InspectPermissions
        )
    }
}

impl std::fmt::Display for SftpRequest {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str(self.label())
    }
}

/// Disposition of a request that did not yield a successful acknowledgement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SftpRequestIssue {
    NotSubmitted,
    Rejected,
    Unresolved,
    ObservationFailed,
}

/// The last successful mutation and exceptional requests, in submission order.
#[derive(Clone, Debug, Default)]
pub struct SftpReceipt {
    pub last_acknowledged: Option<SftpRequest>,
    pub issues: Vec<(SftpRequest, SftpRequestIssue)>,
    pub(crate) write_window: Option<Box<WriteWindowReceipt>>,
    // A failed writer can lose both the pre-close observation and the CLOSE reply.
    pub(crate) cleanup_errors: Option<std::sync::Arc<Vec<io::Error>>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SftpWriteRange {
    pub offset: u64,
    pub length: u64,
    /// `None` means the server acknowledged this range.
    pub issue: Option<SftpRequestIssue>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct WriteWindowReceipt {
    ranges: [SftpWriteRange; payload::WINDOW],
    count: usize,
}

impl SftpReceipt {
    /// Exact write ranges in the incomplete window. Earlier bytes form a contiguous prefix.
    pub fn writes(&self) -> &[SftpWriteRange] {
        self.write_window
            .as_ref()
            .map_or(&[], |window| &window.ranges[..window.count])
    }

    pub(crate) fn unresolved(&self) -> Option<SftpRequest> {
        self.issues
            .iter()
            .rev()
            .find_map(|&(request, issue)| {
                (issue == SftpRequestIssue::Unresolved && !request.observes()).then_some(request)
            })
            .or_else(|| {
                self.writes()
                    .iter()
                    .any(|write| write.issue == Some(SftpRequestIssue::Unresolved))
                    .then_some(SftpRequest::Write)
            })
    }
}

#[derive(Default)]
pub(super) struct WriterProgress {
    pub(super) state: SftpWriterState,
    pub(super) bytes: u64,
    pub(super) stage_removed: bool,
    pub(super) receipt: SftpReceipt,
}

pub(super) struct Pending<'a> {
    pub(super) stopping: &'a AtomicBool,
    pub(super) report: ProgressObserver<'a>,
    pub(super) stage_to_close: Option<super::writer::FailedWriter>,
    pub(super) progress: WriterProgress,
}

impl<'a> Pending<'a> {
    pub(super) fn new(stopping: &'a AtomicBool, report: ProgressObserver<'a>) -> Self {
        Self {
            stopping,
            report,
            stage_to_close: None,
            progress: WriterProgress::default(),
        }
    }

    pub(super) fn acknowledged(&mut self, bytes: u64) {
        self.progress.bytes += bytes;
        if let Some(report) = &mut self.report {
            report(PayloadProgress::Acknowledged(self.progress.bytes));
        }
    }

    pub(super) fn verifying(&mut self) {
        if let Some(report) = &mut self.report {
            report(PayloadProgress::Verifying(self.progress.bytes));
        }
    }

    pub(super) async fn write_window(
        &mut self,
        sftp: &RawSftpSession,
        handle: &SftpHandle,
        chunks: [Vec<u8>; payload::WINDOW],
    ) -> Result<(), SftpMutation> {
        let mut requests = [const { None }; payload::WINDOW];
        let mut offset = self.progress.bytes;
        let mut failure = None;
        for (chunk, slot) in chunks.into_iter().zip(&mut requests) {
            if chunk.is_empty() {
                break;
            }
            match self.submit_write(sftp, handle, offset, &chunk) {
                Ok(request) => *slot = Some(request),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
            offset += chunk.len() as u64;
        }
        self.drain_writes(&mut requests, &mut failure).await;
        if let Some(error) = failure {
            return Err(self.failure(error));
        }
        if let Some(window) = &mut self.progress.receipt.write_window {
            window.count = 0;
        }
        self.check_stopping()
    }

    fn submit_write(
        &mut self,
        sftp: &RawSftpSession,
        handle: &SftpHandle,
        offset: u64,
        chunk: &[u8],
    ) -> io::Result<PendingWrite> {
        let request = crate::fs::check_cancelled(self.stopping).and_then(|()| {
            sftp.write_nowait(handle.as_bytes(), offset, chunk)
                .map_err(|err| sftp_error(SftpRequest::Write.label(), err))
        });
        let window = self
            .progress
            .receipt
            .write_window
            .get_or_insert_with(Box::default);
        window.ranges[window.count] = SftpWriteRange {
            offset,
            length: chunk.len() as u64,
            issue: Some(if request.is_ok() {
                SftpRequestIssue::Unresolved
            } else {
                SftpRequestIssue::NotSubmitted
            }),
        };
        window.count += 1;
        request
    }

    async fn drain_writes(
        &mut self,
        requests: &mut [Option<PendingWrite>; payload::WINDOW],
        failure: &mut Option<io::Error>,
    ) {
        poll_fn(|cx| {
            for (index, slot) in requests.iter_mut().enumerate() {
                let Some(request) = slot else { continue };
                if let Poll::Ready(reply) = Pin::new(request).poll(cx) {
                    *slot = None;
                    self.write_reply(index, reply, failure);
                }
            }
            if requests.iter().any(Option::is_some) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
    }

    fn write_reply(
        &mut self,
        index: usize,
        reply: Result<russh_sftp::protocol::Status, Error>,
        failure: &mut Option<io::Error>,
    ) {
        let receipt = &mut self.progress.receipt;
        let window = receipt
            .write_window
            .as_mut()
            .expect("submitted payload window");
        let range = &mut window.ranges[index];
        match reply {
            Ok(_) => {
                let bytes = range.length;
                range.issue = None;
                receipt.last_acknowledged = Some(SftpRequest::Write);
                self.acknowledged(bytes);
            }
            Err(error) => {
                range.issue = Some(request_issue(false, &error));
                failure.get_or_insert_with(|| sftp_error(SftpRequest::Write.label(), error));
            }
        }
    }

    pub(super) fn check_stopping(&self) -> Result<(), SftpMutation> {
        if self.stopping.load(Ordering::Relaxed) {
            return Err(SftpMutation::Failed(interrupted()));
        }
        Ok(())
    }

    pub(super) async fn close(
        &mut self,
        sftp: &RawSftpSession,
        handle: SftpHandle,
    ) -> Result<(), SftpMutation> {
        self.progress.state = SftpWriterState::CloseUnconfirmed;
        self.request(SftpRequest::Close, sftp.close(handle)).await?;
        self.progress.state = SftpWriterState::Closed;
        Ok(())
    }

    pub(super) async fn request<T>(
        &mut self,
        purpose: SftpRequest,
        request: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, SftpMutation> {
        use SftpRequestIssue::{NotSubmitted, ObservationFailed, Unresolved};

        if !matches!(purpose, SftpRequest::Close | SftpRequest::StageRemove)
            && let Err(error) = self.check_stopping()
        {
            self.progress.receipt.issues.push((purpose, NotSubmitted));
            return Err(error);
        }
        let receipt = &mut self.progress.receipt;
        let index = receipt.issues.len();
        let observing = purpose.observes();
        receipt.issues.push((
            purpose,
            if observing {
                ObservationFailed
            } else {
                Unresolved
            },
        ));
        match timeout(CONNECT_TIMEOUT, request).await {
            Ok(Ok(value)) => {
                receipt.issues.remove(index);
                if !observing {
                    receipt.last_acknowledged = Some(purpose);
                }
                Ok(value)
            }
            Ok(Err(error)) => {
                receipt.issues[index].1 = request_issue(observing, &error);
                Err(self.failure(sftp_error(purpose.label(), error)))
            }
            Err(_) => Err(self.failure(timed_out(purpose.label()))),
        }
    }

    pub(super) fn observed<T>(
        &mut self,
        purpose: SftpRequest,
        result: Result<T, SftpMutation>,
    ) -> Result<T, SftpMutation> {
        result.inspect_err(|_| {
            self.progress
                .receipt
                .issues
                .push((purpose, SftpRequestIssue::ObservationFailed));
        })
    }

    pub(super) fn failure(&self, error: io::Error) -> SftpMutation {
        match self.progress.receipt.unresolved() {
            Some(operation) => SftpMutation::OutcomeUnknown { operation, error },
            None => SftpMutation::Failed(error),
        }
    }
}

fn request_issue(observing: bool, error: &Error) -> SftpRequestIssue {
    use SftpRequestIssue::{NotSubmitted, ObservationFailed, Rejected, Unresolved};
    if matches!(error, Error::Limited(_)) {
        return NotSubmitted;
    }
    if observing {
        return ObservationFailed;
    }
    match error {
        Error::Status(status)
            if !matches!(
                status.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            ) =>
        {
            Rejected
        }
        _ => Unresolved,
    }
}

#[cfg(test)]
mod tests;
