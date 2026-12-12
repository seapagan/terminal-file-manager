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
