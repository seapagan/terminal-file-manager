use super::*;
use russh_sftp::protocol::SftpString;

mod create;
pub(in crate::operations::execute::sftp) use create::create_empty;

#[derive(Debug)]
pub(in crate::operations::execute::sftp) struct Uploaded {
    pub attributes: FileAttributes,
    pub link_target: Option<SftpString>,
}

pub(in crate::operations::execute::sftp) async fn upload(
    worker: &mut Worker<'_>,
    source: &Entry,
    destination: &SftpPath,
    previous: Option<&FileAttributes>,
    result: &mut EntryResult,
) -> safety::Result<Uploaded> {
    let mut session = super::transport::SessionTransport::single(worker.session);
    upload_leaf(worker, &mut session, source, destination, previous, result).await
}

pub(in crate::operations::execute::sftp) async fn upload_leaf(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &Entry,
    destination: &SftpPath,
    previous: Option<&FileAttributes>,
    result: &mut EntryResult,
) -> safety::Result<Uploaded> {
    fs::check_cancelled(worker.cancel())?;
    let parents = safety::Parents::capture(source.local_path())?;
    let link_target = upload_link_target(worker, source)?;
    let (stage, evidence) = stage_upload(
        worker,
        transport,
        source,
        destination,
        link_target.as_ref(),
        result,
    )
    .await?;
    if let Err(error) = approve_publication(worker, source, &parents, &stage, previous) {
        return Err(abort_upload(stage, evidence, result, error).await);
    }
    let mode = previous.map_or(SftpCommit::Publish, |_| SftpCommit::Replace);
    let committed = publish_upload(
        worker,
        transport,
        stage,
        destination,
        mode,
        result,
        (evidence, link_target.as_ref()),
    )
    .await?;
    if link_target.is_none() {
        report_upload_atime(source, &committed, result);
    }
    Ok(Uploaded {
        attributes: committed,
        link_target,
    })
}

async fn stage_upload<T: Transport>(
    worker: &mut impl JobContext,
    transport: &mut T,
    source: &Entry,
    destination: &SftpPath,
    link_target: Option<&SftpString>,
    result: &mut EntryResult,
) -> safety::Result<(T::Stage, SftpRecovery)> {
    if let Some(target) = link_target {
        safety::revalidate(source, true)?;
        return stage_link_upload(worker, transport, destination, target, result).await;
    }
    stage_regular_upload(worker, transport, source, destination, result).await
}

fn approve_publication(
    worker: &impl JobContext,
    source: &Entry,
    parents: &safety::Parents,
    stage: &impl UploadStage,
    previous: Option<&FileAttributes>,
) -> safety::Result<()> {
    if !stage.approves(previous) {
        return Err(safety::changed("SFTP destination changed since approval"));
    }
    fs::check_cancelled(worker.cancel())?;
    parents.validate()?;
    safety::revalidate(source, true)
}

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

fn upload_link_target(
    worker: &impl JobContext,
    source: &Entry,
) -> safety::Result<Option<SftpString>> {
    match source.kind {
        EntryKind::File => return Ok(None),
        EntryKind::Link => require_link_checksum_supported(worker)?,
        _ => return Err(unsupported("Unsupported native upload entry")),
    }
    let target = source
        .link_target
        .as_deref()
        .ok_or_else(|| unsupported("Native symlink target could not be read"))?;
    let bytes = link_bytes(target)?;
    Ok(Some(bytes.into()))
}

#[cfg(unix)]
fn link_bytes(path: &Path) -> safety::Result<&[u8]> {
    use std::os::unix::ffi::OsStrExt;

    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() {
        return Err(unsupported("Empty native symlink target"));
    }
    Ok(bytes)
}

#[cfg(not(unix))]
fn link_bytes(path: &Path) -> safety::Result<&[u8]> {
    path.to_str()
        .filter(|text| !text.is_empty())
        .map(str::as_bytes)
        .ok_or_else(|| unsupported("Native symlink target has no lossless SFTP representation"))
}

pub(super) async fn stage_link_upload<T: Transport>(
    worker: &mut impl JobContext,
    transport: &mut T,
    destination: &SftpPath,
    target: &SftpString,
    result: &mut EntryResult,
) -> safety::Result<(T::Stage, SftpRecovery)> {
    let path = reserve_stage(worker, transport, destination)?;
    let stage = transport
        .stage_link(
            destination,
            path.as_bytes(),
            target.as_bytes(),
            worker.cancel(),
        )
        .await
        .map_err(|failure| record_stage_failure(worker, destination, failure, result))?;
    let mut evidence = verified_upload(worker, path, result);
    evidence.writer = SftpWriterState::LinkCreated;
    Ok((stage, evidence))
}

async fn stage_regular_upload<T: Transport>(
    worker: &mut impl JobContext,
    transport: &mut T,
    source: &Entry,
    destination: &SftpPath,
    result: &mut EntryResult,
) -> safety::Result<(T::Stage, SftpRecovery)> {
    let file = open_upload(source)?;
    let size = file.metadata()?.len();
    let options = upload_options(source, worker.checksum(), result);
    let path = reserve_stage(worker, transport, destination)?;
    let (cancel, notify) = worker.stream_context();
    let reading = reading_progress(notify, result);
    let reader = NativeReader {
        file,
        cancel,
        bytes: 0,
        progress: reading,
    };
    let stage = transport
        .stage((destination, &path), reader, size, options, cancel)
        .await
        .map_err(|failure| record_stage_failure(worker, destination, failure, result))?;
    result.bytes = size;
    result.checksum_verified = stage.verification().checksum_verified;
    if !stage.verification().metadata_supported {
        note(
            result,
            "The server does not support the requested file metadata.",
        );
    }
    let evidence = verified_upload(worker, path, result);
    Ok((stage, evidence))
}

pub(super) fn record_stage_failure(
    worker: &mut impl JobContext,
    destination: &SftpPath,
    failure: SftpStageFailure,
    result: &mut EntryResult,
) -> Failure {
    result.bytes = failure.acknowledged_bytes;
    let evidence = SftpRecovery::from_stage_failure(destination, &failure);
    let mut error = classify_remote_mutation(worker, failure.error);
    match evidence {
        Ok(Some(evidence)) => retain_stage(&mut error, result, evidence),
        Ok(None) => {}
        Err(invalid) => error
            .detail
            .push_str(&format!(" Invalid SFTP stage evidence. {invalid}")),
    }
    error
}

pub(super) fn reserve_stage(
    worker: &mut impl JobContext,
    transport: &impl Transport,
    destination: &SftpPath,
) -> safety::Result<SftpPath> {
    fs::check_cancelled(worker.cancel())?;
    let raw = transport
        .stage_path(destination)
        .map_err(mutation_failure)?;
    let path = destination.raw_sibling(&raw)?;
    let candidate = OperationPath::Sftp(path.clone());
    let decision = worker.notify()(Event::ReserveDestination(candidate));
    fs::check_cancelled(worker.cancel())?;
    if !matches!(decision, Decision::Replace) {
        return Err(safety::changed("Private SFTP staging claim refused"));
    }
    Ok(path)
}

fn open_upload(source: &Entry) -> safety::Result<File> {
    safety::revalidate(source, true)?;
    let file = staging::open_source(source.local_path())?;
    safety::opened_object(source, &file)?;
    let metadata = file.metadata()?;
    if Some(metadata.len()) != source.size || metadata.modified().ok() != source.modified {
        return Err(safety::changed(
            "Opened source differs from the approved file",
        ));
    }
    Ok(file)
}

pub(super) fn upload_options(
    source: &Entry,
    checksum: bool,
    result: &mut EntryResult,
) -> SftpStageOptions {
    let times = source
        .accessed
        .and_then(sftp_time)
        .zip(source.modified.and_then(sftp_time));
    if times.is_none() {
        note(
            result,
            "Source timestamps are unavailable or outside the SFTP v3 range.",
        );
    }
    if source.mode.is_none() {
        note(result, "Source Unix permission bits are unavailable.");
    }
    SftpStageOptions {
        checksum,
        mode: source.mode,
        times,
    }
}

pub(super) fn report_upload_atime(
    source: &Entry,
    committed: &FileAttributes,
    result: &mut EntryResult,
) {
    if source
        .accessed
        .and_then(sftp_time)
        .is_some_and(|time| committed.atime != Some(time))
    {
        note(
            result,
            "The server did not retain the requested access timestamp.",
        );
    }
}

fn sftp_time(time: SystemTime) -> Option<u32> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs()
        .try_into()
        .ok()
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
        && let Err(error) = discard_upload(stage, evidence.clone(), result).await
    {
        note(result, &error.detail);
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
        if let Err(cleanup) = discard_upload(stage, evidence, result).await {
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
    match transport.stat(path).await {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            worker.remote_error(error);
            false
        }
    }
}

fn retain_stage(error: &mut Failure, result: &mut EntryResult, evidence: SftpRecovery) {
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
    stage: impl UploadStage,
    evidence: SftpRecovery,
    result: &mut EntryResult,
    mut cause: Failure,
) -> Failure {
    if let Err(cleanup) = discard_upload(stage, evidence, result).await {
        cause.detail.push(' ');
        cause.detail.push_str(&cleanup.detail);
    }
    cause
}

async fn discard_upload(
    stage: impl UploadStage,
    mut evidence: SftpRecovery,
    result: &mut EntryResult,
) -> safety::Result<()> {
    stage.discard().await.map_err(|error| {
        if let SftpMutation::OutcomeUnknown { operation, .. } = &error {
            evidence
                .receipt
                .issues
                .push((*operation, crate::ssh::SftpRequestIssue::Unresolved));
        }
        evidence.phase = SftpRecoveryPhase::StageCleanup;
        let mut error = unknown(format!(
            "SFTP private stage cleanup unverified. {}",
            mutation_failure(error).detail
        ));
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
    let actual = transport
        .stat(destination)
        .await
        .map_err(|error| observation_failure(worker, error))?;
    if !same_named_entry(expected, &actual) {
        return Err(committed_changed());
    }
    if let Some(expected) = link_target
        && &transport
            .read_link(destination)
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

struct NativeReader<'a, F> {
    file: File,
    cancel: &'a AtomicBool,
    bytes: u64,
    progress: F,
}

impl<F: FnMut(u64) + Unpin> AsyncRead for NativeReader<'_, F> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        fs::check_cancelled(self.cancel)?;
        let capacity = output.remaining().min(CHUNK);
        let count = self.file.read(output.initialize_unfilled_to(capacity))?;
        output.advance(count);
        self.bytes += count as u64;
        let bytes = self.bytes;
        (self.progress)(bytes);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests;
