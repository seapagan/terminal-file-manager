use super::*;

pub(in crate::operations::execute::sftp) async fn create_empty(
    worker: &mut Worker<'_>,
    destination: &SftpPath,
    result: &mut EntryResult,
) -> safety::Result<()> {
    let mut transport = super::transport::SessionTransport {
        endpoints: worker.endpoints,
        scope: None,
    };
    stage_empty_file(worker, &mut transport, destination, result).await
}

async fn stage_empty_file(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    destination: &SftpPath,
    result: &mut EntryResult,
) -> safety::Result<()> {
    let path = reserve_stage(worker, transport, destination).await?;
    let stage = transport
        .stage(
            (destination, &path),
            tokio::io::empty(),
            0,
            SftpStageOptions::default(),
            (worker.cancel(), None),
        )
        .await
        .map_err(|failure| record_stage_failure(worker, destination, failure, result))?;
    let evidence = verified_upload(worker, path, result);
    if !stage.approves(None) {
        let error = safety::changed("SFTP destination already exists");
        return Err(abort_upload(worker, stage, evidence, result, error).await);
    }
    publish_upload(
        worker,
        transport,
        stage,
        destination,
        SftpCommit::Publish,
        result,
        (evidence, None),
    )
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::execute::sftp::payload::tests::{
        Job, REMOTE, STAGE, StageHandle, Wire, evidence, regular, remote, result,
    };

    #[tokio::test]
    async fn refused_empty_file_stage_claim_sends_no_mutation() {
        let mut wire = Wire::default();
        let mut job = Job::new(false, |event| {
            assert!(matches!(event, Event::ReserveDestination(path)
                if path == OperationPath::Sftp(remote(STAGE))));
            Decision::Skip
        });
        let mut result = result(Path::new("unused"), true, EntryKind::File);
        let error = stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Changed);
        assert!(result.recovery.is_none());
    }

    #[tokio::test]
    async fn rejected_stage_creation_leaves_no_recovery_evidence() {
        let mut wire = Wire {
            upload: Some(Err(SftpStageFailure {
                stage_removed: false,
                receipt: Default::default(),
                path: STAGE.into(),
                writer: SftpWriterState::Absent,
                acknowledged_bytes: 0,
                error: SftpMutation::Failed(io::ErrorKind::PermissionDenied.into()),
            })),
            ..Wire::default()
        };
        let mut job = Job::new(false, |event| {
            assert!(matches!(event, Event::ReserveDestination(_)));
            Decision::Replace
        });
        let mut result = result(Path::new("unused"), true, EntryKind::File);

        let error = stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap_err();

        assert_eq!(error.outcome, Outcome::Failed);
        assert_eq!(job.errors, [io::ErrorKind::PermissionDenied]);
        assert!(result.recovery.is_none());
    }

    #[tokio::test]
    async fn foreign_stage_failure_cannot_claim_a_path_outside_the_creation_directory() {
        let mut wire = Wire {
            upload: Some(Err(SftpStageFailure {
                stage_removed: false,
                receipt: Default::default(),
                path: b"/elsewhere/.stage".as_slice().into(),
                writer: SftpWriterState::CreateUnconfirmed,
                acknowledged_bytes: 0,
                error: SftpMutation::OutcomeUnknown {
                    operation: SftpRequest::Open,
                    error: io::ErrorKind::ConnectionReset.into(),
                },
            })),
            ..Wire::default()
        };
        let mut job = Job::new(false, |event| {
            assert!(matches!(event, Event::ReserveDestination(path)
                if path == OperationPath::Sftp(remote(STAGE))));
            Decision::Replace
        });
        let mut result = result(Path::new("unused"), true, EntryKind::File);

        let error = stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap_err();

        assert_eq!(error.outcome, Outcome::OutcomeUnknown);
        assert!(error.detail.contains("Invalid SFTP stage evidence"));
        assert!(result.recovery.is_none());
    }

    #[tokio::test]
    async fn occupied_name_discards_only_the_empty_stage() {
        let mut stage = StageHandle::new(regular(0));
        stage.approves = false;
        let operations = stage.operations.clone();
        let mut wire = Wire {
            upload: Some(Ok(stage)),
            ..Wire::default()
        };
        let mut job = Job::new(false, |_| Decision::Replace);
        let mut result = result(Path::new("unused"), true, EntryKind::File);

        let error = stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap_err();

        assert_eq!(error.outcome, Outcome::Changed);
        assert_eq!(*operations.borrow(), ["discard"]);
        assert!(wire.uploaded.is_empty());
        assert!(result.recovery.is_none());
    }

    #[tokio::test]
    async fn empty_payload_is_published_without_replacement_and_verified() {
        let stage = StageHandle::new(regular(0));
        let operations = stage.operations.clone();
        let mut wire = Wire {
            upload: Some(Ok(stage)),
            stats: [Ok(regular(0))].into(),
            ..Wire::default()
        };
        let mut job = Job::new(false, |event| {
            if let Event::ReserveDestination(path) = event {
                assert_eq!(path, OperationPath::Sftp(remote(STAGE)));
            }
            Decision::Replace
        });
        let mut result = result(Path::new("unused"), true, EntryKind::File);

        stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap();

        assert_eq!(*operations.borrow(), ["publish", "discard"]);
        assert!(wire.stats.is_empty());
        assert!(wire.uploaded.is_empty());
        assert!(result.recovery.is_none());
    }

    #[tokio::test]
    async fn unpublished_stage_is_preserved_if_publication_reply_is_lost() {
        let mut stage = StageHandle::new(regular(0));
        stage.publication = Err((
            SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Rename,
                error: io::ErrorKind::ConnectionReset.into(),
            },
            false,
        ));
        let operations = stage.operations.clone();
        let mut wire = Wire {
            upload: Some(Ok(stage)),
            ..Wire::default()
        };
        let mut job = Job::new(false, |_| Decision::Replace);
        let mut result = result(Path::new("unused"), true, EntryKind::File);

        let error = stage_empty_file(&mut job, &mut wire, &remote(REMOTE), &mut result)
            .await
            .unwrap_err();

        assert_eq!(error.outcome, Outcome::OutcomeUnknown);
        assert_eq!(*operations.borrow(), ["publish"]);
        let evidence = evidence(&result);
        assert_eq!(evidence.phase, SftpRecoveryPhase::Publication);
        assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
    }
}
