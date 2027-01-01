use super::*;

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) fn mkdir_failure(
        &mut self,
        failure: MkdirFailure,
        result: &mut EntryResult,
    ) -> AttemptFailure {
        match failure {
            MkdirFailure::Rejected(error) => AttemptFailure::Mkdir(self.remote_error(error)),
            MkdirFailure::Mutation(error) => {
                let failure = self.mutation_failure(
                    error,
                    SftpRecoveryPhase::DirectoryCreation,
                    None,
                    result,
                );
                if failure.outcome == Outcome::Changed {
                    AttemptFailure::Mkdir(failure)
                } else {
                    failure.into()
                }
            }
        }
    }

    pub(super) fn mutation_failure(
        &mut self,
        error: SftpMutation,
        phase: SftpRecoveryPhase,
        last: Option<SftpRecoveryPhase>,
        result: &mut EntryResult,
    ) -> Failure {
        match error {
            SftpMutation::Failed(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                safety::changed(&error.to_string())
            }
            SftpMutation::Failed(error) => self.remote_error(error),
            SftpMutation::OutcomeUnknown { operation, error } => {
                result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
                    receipt: SftpReceipt {
                        last_acknowledged: None,
                        issues: vec![(
                            operation,
                            if operation.observes() {
                                crate::ssh::SftpRequestIssue::ObservationFailed
                            } else {
                                crate::ssh::SftpRequestIssue::Unresolved
                            },
                        )],
                        ..Default::default()
                    },
                    stage: None,
                    phase,
                    last_acknowledged: last,
                    writer: SftpWriterState::Absent,
                    acknowledged_bytes: result.bytes,
                })));
                Failure {
                    outcome: Outcome::OutcomeUnknown,
                    detail: format!("{operation} may have executed: {error}"),
                }
            }
        }
    }
}
