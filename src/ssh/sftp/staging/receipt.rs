use super::*;

#[derive(Default)]
pub(super) struct WriterProgress {
    pub(super) state: SftpWriterState,
    pub(super) bytes: u64,
}

pub(super) struct Pending<'a> {
    pub(super) stopping: &'a AtomicBool,
    pub(super) operation: Option<&'static str>,
    pub(super) stage_to_close: Option<SftpHandle>,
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
        self.request("SFTP file close", sftp.close(handle)).await?;
        self.progress.state = SftpWriterState::Closed;
        Ok(())
    }

    pub(super) async fn request<T>(
        &mut self,
        operation: &'static str,
        request: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, SftpMutation> {
        if operation != "SFTP file close" {
            self.check_stopping()?;
        }
        self.operation = Some(operation);
        let result = match timeout(CONNECT_TIMEOUT, request).await {
            Ok(result) => result,
            Err(_) => return Err(self.failure(timed_out(operation))),
        };
        match result {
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

    pub(super) fn failure(&self, error: io::Error) -> SftpMutation {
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

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::Status;

    fn status(status_code: StatusCode) -> Error {
        Error::Status(Status {
            id: 1,
            status_code,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    #[tokio::test]
    async fn request_distinguishes_unsent_rejected_and_unacknowledged_mutations() {
        let stopping = AtomicBool::new(true);
        let mut pending = Pending {
            stopping: &stopping,
            operation: None,
            stage_to_close: None,
            progress: WriterProgress::default(),
        };
        let result = pending
            .request::<()>("write", async { panic!("cancelled request was polled") })
            .await;
        assert!(matches!(result, Err(SftpMutation::Failed(error))
            if error.kind() == io::ErrorKind::Interrupted));
        assert_eq!(pending.operation, None);

        stopping.store(false, Ordering::Relaxed);
        for rejection in [
            status(StatusCode::PermissionDenied),
            Error::Limited("packet limit".into()),
        ] {
            let result = pending
                .request::<()>("write", async { Err(rejection) })
                .await;
            assert!(matches!(result, Err(SftpMutation::Failed(_))));
            assert_eq!(pending.operation, None);
        }

        for lost_reply in [
            status(StatusCode::ConnectionLost),
            status(StatusCode::NoConnection),
            Error::UnexpectedPacket,
        ] {
            let result = pending
                .request::<()>("write", async { Err(lost_reply) })
                .await;
            assert!(matches!(
                result,
                Err(SftpMutation::OutcomeUnknown {
                    operation: "write",
                    ..
                })
            ));
            assert_eq!(pending.operation, Some("write"));
        }

        stopping.store(true, Ordering::Relaxed);
        pending
            .request("SFTP file close", async { Ok(()) })
            .await
            .unwrap();
        assert_eq!(pending.operation, None);
    }
}
