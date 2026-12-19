//! Execute one approved remote Trash root and retain its recovery evidence.
use super::*;
use crate::operations::{TrashResult, trash::Receipt};

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn trash_root(
        &mut self,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        let OperationPath::Sftp(root) = path else {
            return Err(invalid("SFTP Trash requires a remote target").into());
        };
        let plan = self.plan;
        let preview = plan
            .preview
            .as_ref()
            .ok_or_else(|| invalid("SFTP Trash requires an approved preview"))?;
        let approved = preview
            .sftp_trash(root)
            .ok_or_else(|| safety::changed("SFTP Trash location is absent from the preview"))?;
        let entries = preview
            .sftp_entries(root)
            .ok_or_else(|| safety::changed("SFTP Trash root is absent from the preview"))?;
        preview
            .validate_sftp_root(root, self.session, self.cancel)
            .await?;
        result.destination = Some(OperationPath::Sftp(approved.payload.clone()));
        let source = entries.last().expect("approved preview root");
        T::trash(self, source, approved, result).await?;

        let directories = entries
            .iter()
            .filter(|entry| entry.attributes.file_type() == FileType::Dir)
            .count() as u64;
        result.trash = Some(TrashResult {
            receipt: Receipt::Sftp {
                path: approved.payload.clone(),
                info: approved.info.clone(),
            },
            validated_files: entries.len() as u64 - directories,
            validated_directories: directories,
        });
        Ok(())
    }
}

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) fn trash_failure(
        &mut self,
        failure: crate::ssh::SftpTrashFailure,
        info: &SftpPath,
        result: &mut EntryResult,
    ) -> Failure {
        let (phase, last_acknowledged) = trash_progress(&failure);
        let mut error = self.mutation_failure(failure.error, phase, last_acknowledged, result);
        if failure.metadata_may_remain {
            use std::fmt::Write as _;
            write!(error.detail, " Inspect Trash recovery metadata at {info}.")
                .expect("writing to a String");
            result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
                stage: Some(OperationPath::Sftp(info.clone())),
                phase,
                last_acknowledged,
                writer: failure.writer,
                acknowledged_bytes: failure.acknowledged_bytes,
            })));
        }
        error
    }
}

fn trash_progress(
    failure: &crate::ssh::SftpTrashFailure,
) -> (SftpRecoveryPhase, Option<SftpRecoveryPhase>) {
    use crate::ssh::SftpTrashPhase;
    use SftpRecoveryPhase::{
        StageClose, StageCreation, StageWrite, TrashCleanup, TrashMetadata, TrashRename,
    };
    match failure.phase {
        SftpTrashPhase::Metadata => (
            TrashMetadata,
            match failure.writer {
                SftpWriterState::Closed => Some(StageClose),
                SftpWriterState::Open | SftpWriterState::CloseUnconfirmed => {
                    Some(if failure.acknowledged_bytes == 0 {
                        StageCreation
                    } else {
                        StageWrite
                    })
                }
                _ => None,
            },
        ),
        SftpTrashPhase::Rename => (TrashRename, Some(TrashMetadata)),
        SftpTrashPhase::Verify => (TrashRename, Some(TrashRename)),
        SftpTrashPhase::Cleanup => (TrashCleanup, Some(TrashMetadata)),
    }
}

pub(super) async fn send_trash(
    worker: &mut Worker<'_>,
    source: &crate::operations::preview::SftpPreviewEntry,
    approved: &crate::operations::trash::ApprovedTrash,
    result: &mut EntryResult,
) -> Result<()> {
    if !approved.store.missing.is_empty() {
        worker.prepare_trash_store(approved, result).await?;
    }
    let info = crate::operations::trash::metadata::remote_trashinfo(
        &approved.store.original,
        time::OffsetDateTime::now_utc(),
        approved.store.offset,
    );
    let request = crate::ssh::SftpTrashRequest {
        source: source.path.as_bytes(),
        expected: &source.attributes,
        expected_link_target: source.link_target.as_ref().map(SftpString::as_bytes),
        payload: approved.payload.as_bytes(),
        metadata: approved.info.as_bytes(),
        metadata_bytes: info.as_bytes(),
        owner_uid: approved.store.owner_uid,
    };
    cancellable(worker.cancel, |cancelled| {
        worker.session.trash_sftp_operation(
            request,
            async |raw| approved.store.verify_raw(raw).await,
            cancelled,
        )
    })
    .await
    .map_err(|error| worker.trash_failure(error, &approved.info, result))
}

impl Worker<'_> {
    async fn prepare_trash_store(
        &mut self,
        approved: &crate::operations::trash::ApprovedTrash,
        result: &mut EntryResult,
    ) -> Result<()> {
        let store = approved
            .store
            .revalidate(self.session, &approved.source, self.cancel)
            .await?;
        let mut acknowledged = None;
        for directory in store.missing {
            self.check_cancel()?;
            let response = cancellable(self.cancel, |cancelled| {
                self.session
                    .mkdir_sftp_operation(directory.as_bytes(), Some(0o700), cancelled)
            })
            .await;
            if let Err(error) = response {
                let failure = self.mutation_failure(
                    error,
                    SftpRecoveryPhase::TrashStore,
                    acknowledged,
                    result,
                );
                if let Some(Recovery::Sftp(evidence)) = result.recovery.as_mut() {
                    evidence.stage = Some(OperationPath::Sftp(directory));
                }
                return Err(failure);
            }
            acknowledged = Some(SftpRecoveryPhase::TrashStore);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::{SftpTrashFailure, SftpTrashPhase};

    #[test]
    fn trash_metadata_records_only_acknowledged_writer_progress() {
        use SftpRecoveryPhase::{StageClose, StageCreation, StageWrite, TrashMetadata};
        use SftpWriterState::{Absent, CloseUnconfirmed, Closed, CreateUnconfirmed, Open};
        for (writer, bytes, acknowledged) in [
            (Absent, 0, None),
            (CreateUnconfirmed, 0, None),
            (Open, 0, Some(StageCreation)),
            (CloseUnconfirmed, 7, Some(StageWrite)),
            (Closed, 7, Some(StageClose)),
        ] {
            let failure = failure(SftpTrashPhase::Metadata, writer, bytes);
            assert_eq!(trash_progress(&failure), (TrashMetadata, acknowledged));
        }
    }

    #[test]
    fn trash_recovery_distinguishes_rename_verification_and_cleanup() {
        use SftpRecoveryPhase::{TrashCleanup, TrashMetadata, TrashRename};
        use SftpTrashPhase::{Cleanup, Rename, Verify};
        for (phase, attempted, acknowledged) in [
            (Rename, TrashRename, TrashMetadata),
            (Verify, TrashRename, TrashRename),
            (Cleanup, TrashCleanup, TrashMetadata),
        ] {
            let failure = failure(phase, SftpWriterState::Closed, 7);
            assert_eq!(trash_progress(&failure), (attempted, Some(acknowledged)));
        }
    }

    fn failure(phase: SftpTrashPhase, writer: SftpWriterState, bytes: u64) -> SftpTrashFailure {
        SftpTrashFailure {
            error: SftpMutation::OutcomeUnknown {
                operation: "SFTP Trash",
                error: io::ErrorKind::ConnectionReset.into(),
            },
            phase,
            writer,
            acknowledged_bytes: bytes,
            metadata_may_remain: writer != SftpWriterState::Absent,
        }
    }
}
