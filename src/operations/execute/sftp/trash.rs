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
        self.validate_destructive_preview(preview, std::slice::from_ref(root))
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
        use crate::ssh::SftpTrashPhase;
        let phase = match failure.phase {
            SftpTrashPhase::Metadata => SftpRecoveryPhase::TrashMetadata,
            SftpTrashPhase::Rename | SftpTrashPhase::Verify => SftpRecoveryPhase::TrashRename,
            SftpTrashPhase::Cleanup => SftpRecoveryPhase::TrashCleanup,
        };
        if !failure.metadata_may_remain {
            return self.mutation_failure(failure.error, phase, None, result);
        }

        let mut error = payload::writer_failure(self, failure.error, &failure.receipt);
        use std::fmt::Write as _;
        write!(error.detail, " Inspect Trash recovery metadata at {info}.")
            .expect("writing to a String");
        let mut evidence = SftpRecovery::writer_failure(
            info.clone(),
            phase,
            failure.writer,
            failure.acknowledged_bytes,
            failure.receipt,
        );
        if matches!(
            failure.phase,
            SftpTrashPhase::Rename | SftpTrashPhase::Cleanup
        ) && evidence.last_acknowledged != Some(phase)
        {
            evidence.last_acknowledged = Some(SftpRecoveryPhase::TrashMetadata);
        }
        result.recovery = Some(Recovery::Sftp(Box::new(evidence)));
        error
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
        worker.endpoints.source.trash_sftp_operation(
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
        let missing = approved
            .store
            .revalidate(self.endpoints.source, &approved.source, self.cancel)
            .await
            .map_err(|error| self.remote_error(error))?;
        let mut acknowledged = None;
        for directory in missing {
            self.check_cancel()?;
            let response = cancellable(self.cancel, |cancelled| {
                self.endpoints.source.mkdir_sftp_operation(
                    directory.as_bytes(),
                    Some(0o700),
                    cancelled,
                )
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
