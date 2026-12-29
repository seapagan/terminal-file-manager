use super::*;
use russh_sftp::protocol::SftpString;

pub(super) fn verified_upload(
    worker: &mut impl JobContext,
    path: SftpPath,
    result: &EntryResult,
) -> SftpRecovery {
    progress(worker, result, Stage::Verified);
    SftpRecovery {
        receipt: Default::default(),
        stage: Some(OperationPath::Sftp(path)),
        phase: SftpRecoveryPhase::Publication,
        last_acknowledged: Some(SftpRecoveryPhase::StageVerified),
        writer: SftpWriterState::Closed,
        acknowledged_bytes: result.bytes,
    }
}

pub(super) async fn publish_upload(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    stage: impl UploadStage,
    destination: &SftpPath,
    mode: SftpCommit,
    result: &mut EntryResult,
    (mut evidence, link_target): (SftpRecovery, Option<&SftpString>),
) -> safety::Result<FileAttributes> {
    let expected = stage.attributes().clone();
    progress(worker, result, Stage::Publishing);
    let publication = stage.publish(destination, mode, worker.cancel()).await;
    let publication = match publication {
        Ok(publication) => publication,
        Err(rejection) => {
            let (error, receipt, stage) = *rejection;
            evidence.receipt = receipt;
            return publication_failure(
                worker,
                transport,
                stage,
                error,
                evidence,
                result,
                matches!(mode, SftpCommit::Publish),
            )
            .await;
        }
    };
    result.destination_committed = true;
    evidence.last_acknowledged = Some(SftpRecoveryPhase::Publication);
    progress(worker, result, Stage::Committed);
    verify_publication(
        worker,
        transport,
        destination,
        (&expected, link_target),
        publication,
        evidence,
        result,
    )
    .await
}

async fn verify_publication(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    destination: &SftpPath,
    (expected, link_target): (&FileAttributes, Option<&SftpString>),
    remaining: Option<impl UploadStage>,
    mut evidence: SftpRecovery,
    result: &mut EntryResult,
) -> safety::Result<FileAttributes> {
    if let Some(stage) = remaining
        && let Err(error) = discard_upload(worker, stage, evidence.clone(), result).await
    {
        result.note(&error.detail);
    }
    let actual = observe_committed(worker, transport, destination, expected, link_target).await;
    if actual
        .as_ref()
        .is_err_and(|error| error.outcome == Outcome::OutcomeUnknown)
    {
        if let Some(Recovery::Sftp(cleanup)) = result.recovery.take() {
            evidence = *cleanup;
            evidence.phase = SftpRecoveryPhase::Publication;
        } else {
            evidence.stage = None;
        }
        evidence.receipt.issues.push((
            SftpRequest::InspectPublication,
            crate::ssh::SftpRequestIssue::ObservationFailed,
        ));
        result.recovery = Some(Recovery::Sftp(Box::new(evidence)));
    }
    actual
}

async fn publication_failure(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    stage: Option<impl UploadStage>,
    cause: SftpMutation,
    evidence: SftpRecovery,
    result: &mut EntryResult,
    new_name: bool,
) -> safety::Result<FileAttributes> {
    let admission_refused = matches!(&cause, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::ResourceBusy);
    let check_collision = new_name
        && matches!(&cause, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::Other);
    let mut error = classify_remote_mutation(worker, cause);
    if let Some(stage) = stage.filter(|_| !admission_refused) {
        if let Err(cleanup) = discard_upload(worker, stage, evidence, result).await {
            error.detail.push(' ');
            error.detail.push_str(&cleanup.detail);
            return Err(error);
        }
        if check_collision
            && let Some(OperationPath::Sftp(path)) = &result.destination
            && destination_appeared(worker, transport, path).await
        {
            return Err(safety::changed(
                "SFTP destination appeared before publication",
            ));
        }
    } else {
        retain_stage(&mut error, result, evidence);
    }
    Err(error)
}

async fn destination_appeared(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    path: &SftpPath,
) -> bool {
    match cancellable(worker.cancel(), |cancelled| transport.stat(path, cancelled)).await {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            worker.remote_error(error);
            false
        }
    }
}

pub(super) fn retain_stage(error: &mut Failure, result: &mut EntryResult, evidence: SftpRecovery) {
    use std::fmt::Write as _;

    if let Some(path) = &evidence.stage {
        let state = if error.outcome == Outcome::OutcomeUnknown {
            "Private stage may remain at"
        } else {
            "Private stage left for inspection at"
        };
        write!(error.detail, " {state} {path}.").expect("write to String");
    }
    result.recovery = Some(Recovery::Sftp(Box::new(evidence)));
}

pub(super) async fn abort_upload(
    worker: &mut impl JobContext,
    stage: impl UploadStage,
    evidence: SftpRecovery,
    result: &mut EntryResult,
    mut cause: Failure,
) -> Failure {
    if let Err(cleanup) = discard_upload(worker, stage, evidence, result).await {
        cause.detail.push(' ');
        cause.detail.push_str(&cleanup.detail);
    }
    cause
}

async fn discard_upload(
    worker: &mut impl JobContext,
    stage: impl UploadStage,
    mut evidence: SftpRecovery,
    result: &mut EntryResult,
) -> safety::Result<()> {
    stage.discard().await.map_err(|error| {
        // A connection failure pauses later operands, not verification of this publication.
        let detail = match error {
            SftpMutation::Failed(error) => worker.remote_error(error).detail,
            SftpMutation::OutcomeUnknown { operation, error } => {
                evidence
                    .receipt
                    .issues
                    .push((operation, crate::ssh::SftpRequestIssue::Unresolved));
                let cause = worker.remote_error(error);
                format!("{operation} acknowledgement unresolved. {}", cause.detail)
            }
        };
        evidence.phase = SftpRecoveryPhase::StageCleanup;
        let mut error = unknown(format!("SFTP private stage cleanup unverified. {detail}"));
        retain_stage(&mut error, result, evidence);
        error
    })
}

async fn observe_committed(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    destination: &SftpPath,
    expected: &FileAttributes,
    link_target: Option<&SftpString>,
) -> safety::Result<FileAttributes> {
    let actual = cancellable(worker.cancel(), |cancelled| {
        transport.stat(destination, cancelled)
    })
    .await
    .map_err(|error| observation_failure(worker, error))?;
    if !same_named_entry(expected, &actual) {
        return Err(committed_changed());
    }
    if let Some(expected) = link_target
        && &cancellable(worker.cancel(), |cancelled| {
            transport.read_link(destination, cancelled)
        })
        .await
        .map_err(|error| observation_failure(worker, error))?
            != expected
    {
        return Err(committed_changed());
    }
    Ok(actual)
}

fn observation_failure(worker: &mut impl JobContext, error: io::Error) -> Failure {
    if error.kind() == io::ErrorKind::NotFound {
        return committed_changed();
    }
    let diagnostic = worker.remote_error(error);
    unknown(format!(
        "SFTP publication acknowledged but the destination could not be verified. {}",
        diagnostic.detail
    ))
}
