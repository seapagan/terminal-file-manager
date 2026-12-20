use super::*;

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
            Self::Open => "SFTP exclusive open",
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
}

impl SftpReceipt {
    pub(crate) fn unresolved(&self) -> Option<SftpRequest> {
        self.issues.iter().rev().find_map(|&(request, issue)| {
            (issue == SftpRequestIssue::Unresolved && !request.observes()).then_some(request)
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
    pub(super) stage_to_close: Option<super::writer::FailedWriter>,
    pub(super) progress: WriterProgress,
}

impl Pending<'_> {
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
mod tests {
    use super::*;
    use russh_sftp::protocol::Status;

    fn denied() -> Error {
        Error::Status(Status {
            id: 1,
            status_code: StatusCode::PermissionDenied,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    #[tokio::test]
    async fn receipt_keeps_write_rejection_and_unconfirmed_close() {
        use SftpRequest::{Close, Open, Write};
        use SftpRequestIssue::{NotSubmitted, Rejected, Unresolved};
        let stopping = AtomicBool::new(false);
        let mut pending = Pending {
            stopping: &stopping,
            stage_to_close: None,
            progress: WriterProgress::default(),
        };
        pending.request(Open, async { Ok(()) }).await.unwrap();
        pending
            .request::<()>(Write, async { Err(denied()) })
            .await
            .unwrap_err();
        stopping.store(true, Ordering::Relaxed);
        pending
            .request::<()>(Write, async { panic!("unsent write polled") })
            .await
            .unwrap_err();
        assert!(matches!(
            pending
                .request::<()>(Close, async { Err(Error::UnexpectedPacket) })
                .await,
            Err(SftpMutation::OutcomeUnknown {
                operation: Close,
                ..
            })
        ));
        assert_eq!(pending.progress.receipt.last_acknowledged, Some(Open));
        assert_eq!(
            pending.progress.receipt.issues,
            [
                (Write, Rejected),
                (Write, NotSubmitted),
                (Close, Unresolved)
            ]
        );
    }

    #[tokio::test]
    async fn observation_failure_does_not_add_or_erase_mutation_uncertainty() {
        use SftpRequest::{StageFstat, Write};
        use SftpRequestIssue::{ObservationFailed, Unresolved};
        let mut pending = Pending {
            stopping: &AtomicBool::new(false),
            stage_to_close: None,
            progress: WriterProgress::default(),
        };
        let fstat = || async { Err::<(), _>(Error::Timeout) };
        assert!(matches!(
            pending.request(StageFstat, fstat()).await,
            Err(SftpMutation::Failed(_))
        ));
        pending
            .request::<()>(Write, async { Err(Error::Timeout) })
            .await
            .unwrap_err();
        assert!(matches!(
            pending.request(StageFstat, fstat()).await,
            Err(SftpMutation::OutcomeUnknown {
                operation: Write,
                ..
            })
        ));
        assert_eq!(
            pending.progress.receipt.issues,
            [
                (StageFstat, ObservationFailed),
                (Write, Unresolved),
                (StageFstat, ObservationFailed),
            ]
        );
    }
}
