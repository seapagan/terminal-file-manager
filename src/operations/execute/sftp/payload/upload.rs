use super::{
    publication::{abort_upload, publish_upload, retain_stage, verified_upload},
    *,
};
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
    let mut session = super::transport::SessionTransport::single(worker.endpoints.source);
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
