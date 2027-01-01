use super::*;
use russh_sftp::protocol::SftpString;

pub(in crate::operations::execute::sftp) async fn download(
    worker: &mut Worker<'_>,
    source: &SftpPath,
    (expected, link_target): (&FileAttributes, Option<&SftpString>),
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    if expected.file_type() == FileType::Symlink {
        let mut session = super::transport::SessionTransport {
            endpoints: worker.endpoints,
            scope: None,
        };
        return download_leaf(
            worker,
            &mut session,
            source,
            (expected, link_target),
            destination,
            previous,
            result,
        )
        .await;
    }
    let (mut stage, size, claim) =
        prepare_download(worker, expected, destination, previous, result)?;
    let transfer = match claim {
        Ok(()) => download_stage_scoped(worker, source, expected, &mut stage, size, result).await,
        Err(error) => Err(error),
    };
    complete_download(worker, stage, transfer, destination, previous, result)
}

async fn download_stage_scoped(
    worker: &mut Worker<'_>,
    source: &SftpPath,
    expected: &FileAttributes,
    stage: &mut OwnedStage,
    size: u64,
    result: &mut EntryResult,
) -> safety::Result<()> {
    let session = worker.endpoints.source;
    let cancel = worker.cancel;
    cancellable(cancel, |cancelled| {
        session.with_sftp_download(cancelled, async |scope| {
            let mut transport = super::transport::SessionTransport {
                endpoints: worker.endpoints,
                scope: Some(scope),
            };
            Ok(download_stage(
                worker,
                &mut transport,
                source,
                expected,
                stage,
                size,
                result,
            )
            .await)
        })
    })
    .await
    .map_err(|error| worker.remote_error(error))?
}

pub(in crate::operations::execute::sftp) async fn download_leaf(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    (expected, link_target): (&FileAttributes, Option<&SftpString>),
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    if expected.file_type() == FileType::Symlink {
        fs::check_cancelled(worker.cancel())?;
        require_link_checksum_supported(worker)?;
        let target =
            link_target.ok_or_else(|| safety::changed("Missing captured SFTP symlink target"))?;
        return download_link(
            worker,
            transport,
            source,
            (expected, target),
            destination,
            previous,
            result,
        )
        .await;
    }
    let (mut stage, size, claim) =
        prepare_download(worker, expected, destination, previous, result)?;
    let transfer = match claim {
        Ok(()) => {
            download_stage(
                worker, transport, source, expected, &mut stage, size, result,
            )
            .await
        }
        Err(error) => Err(error),
    };
    complete_download(worker, stage, transfer, destination, previous, result)
}

fn prepare_download(
    worker: &mut impl JobContext,
    expected: &FileAttributes,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<(OwnedStage, u64, safety::Result<()>)> {
    fs::check_cancelled(worker.cancel())?;
    let size = regular_size(expected)?;
    safety::destination_matches(destination, previous)?;
    // Remote permissions describe source access. The destination sets published access.
    let stage = OwnedStage::create_download(destination, None, result)?;
    let claim = claim_download(worker, &stage);
    Ok((stage, size, claim))
}

fn complete_download(
    worker: &mut impl JobContext,
    mut stage: OwnedStage,
    transfer: safety::Result<()>,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    let committed =
        transfer.and_then(|()| commit_download(worker, &mut stage, destination, previous, result));
    finish_download(stage, committed, destination, previous, result)
}

#[cfg(unix)]
async fn download_link(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    captured: (&FileAttributes, &SftpString),
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let (expected, target) = captured;
    safety::destination_matches(destination, previous)?;
    check_remote_source(worker, transport, source, expected).await?;
    check_link_target(worker, transport, source, target, result).await?;
    let mut entry = Entry::from_sftp_metadata(
        SftpString::from(source.as_bytes()),
        SftpString::from(source.filename()),
        expected.clone(),
        0,
    );
    entry.link_target = Some(Path::new(OsStr::from_bytes(target.as_bytes())).to_owned());
    let mut stage = OwnedStage::create_download(destination, Some(&entry), result)?;
    let committed = async {
        claim_download(worker, &stage)?;
        verify_link_stage(&mut stage, target.as_bytes())?;
        progress(worker, result, Stage::Verified);
        check_remote_leaf(worker, transport, source, expected).await?;
        check_link_target(worker, transport, source, target, result).await?;
        commit_download(worker, &mut stage, destination, previous, result)
    }
    .await;
    finish_download(stage, committed, destination, previous, result)
}

#[cfg(unix)]
async fn check_link_target(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &SftpString,
    result: &mut EntryResult,
) -> safety::Result<()> {
    let current = cancellable(worker.cancel(), |cancelled| {
        transport.read_link(source, cancelled)
    })
    .await
    .map_err(|error| source_observation_error(worker, result, error))?;
    if &current != expected {
        return Err(safety::changed(
            "SFTP symlink target changed before publication",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_link_stage(stage: &mut OwnedStage, target: &[u8]) -> safety::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if std::fs::read_link(&stage.path)?.as_os_str().as_bytes() != target {
        return Err(safety::changed(
            "Native stage symlink target differs from the SFTP target",
        ));
    }
    stage.seal()
}

#[cfg(not(unix))]
async fn download_link(
    _: &mut impl JobContext,
    _: &mut impl Transport,
    _: &SftpPath,
    _: (&FileAttributes, &SftpString),
    _: &Path,
    _: Option<&Entry>,
    _: &mut EntryResult,
) -> safety::Result<Entry> {
    Err(unsupported(
        "SFTP symlink does not disclose the native Windows link type",
    ))
}

fn finish_download(
    stage: OwnedStage,
    committed: safety::Result<Entry>,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    let mut evidence = stage.download_recovery(destination, previous);
    evidence.committed = committed.as_ref().ok().cloned();
    stage.finish(committed).inspect_err(|error| {
        if error.outcome == Outcome::OutcomeUnknown {
            result.recovery = Some(Recovery::Native(Box::new(evidence)));
        }
    })
}

async fn download_stage(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &FileAttributes,
    stage: &mut OwnedStage,
    size: u64,
    result: &mut EntryResult,
) -> safety::Result<()> {
    check_remote_source(worker, transport, source, expected).await?;
    let file = stage.file.as_mut().expect("regular owned stage");
    let digest = stream_download(worker, transport, source, size, file, result).await?;
    progress(worker, result, Stage::Verifying);
    verify_download(file, expected, size, digest, worker.cancel(), result)?;
    stage.seal()?;
    progress(worker, result, Stage::Verified);
    check_remote_leaf(worker, transport, source, expected).await
}

fn claim_download(worker: &mut impl JobContext, stage: &OwnedStage) -> safety::Result<()> {
    if matches!(worker.notify()(stage.claim_event()), Decision::Cancel) {
        fs::check_cancelled(worker.cancel())?;
        return Err(safety::changed("Private staging claim refused"));
    }
    Ok(())
}

fn commit_download(
    worker: &mut impl JobContext,
    stage: &mut OwnedStage,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    fs::check_cancelled(worker.cancel())?;
    safety::destination_matches(destination, previous)?;
    progress(worker, result, Stage::Publishing);
    fs::check_cancelled(worker.cancel())?;
    if let Err(error) = stage.commit(destination, previous.is_some()) {
        if error.outcome == Outcome::Failed {
            safety::destination_matches(destination, previous)?;
        }
        return Err(error);
    }
    result.destination_committed = true;
    progress(worker, result, Stage::Committed);
    stage
        .committed(destination)
        .map_err(|_| committed_changed())
}

async fn check_remote_source(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &FileAttributes,
) -> safety::Result<()> {
    check_remote_parents(worker, transport, source).await?;
    check_remote_leaf(worker, transport, source, expected).await
}

async fn check_remote_leaf(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &FileAttributes,
) -> safety::Result<()> {
    match cancellable(worker.cancel(), |cancelled| {
        transport.stat(source, cancelled)
    })
    .await
    {
        Ok(actual) if same_named_entry(expected, &actual) => Ok(()),
        Ok(_) => Err(safety::changed("SFTP source changed since approval")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(safety::changed("Approved SFTP source is no longer present"))
        }
        Err(error) => Err(worker.remote_error(error)),
    }
}

async fn stream_download(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    size: u64,
    file: &mut File,
    result: &mut EntryResult,
) -> safety::Result<Option<Sha256>> {
    let digest = worker.checksum().then(Sha256::new);
    let (transfer, digest) = {
        let (cancel, notify) = worker.stream_context();
        let mut report = transfer_progress(notify, result, size);
        let mut sink = NativeWriter {
            file,
            digest,
            bytes: &mut result.bytes,
            cancel,
            progress: |bytes| report(PayloadProgress::Acknowledged(bytes)),
        };
        let transfer = transport.read(source, size, &mut sink, cancel).await;
        (transfer, sink.digest)
    };
    transfer.map_err(|error| worker.remote_error(error))?;
    file.flush()?;
    Ok(digest)
}

fn verify_download(
    file: &mut File,
    expected: &FileAttributes,
    size: u64,
    digest: Option<Sha256>,
    cancel: &AtomicBool,
    result: &mut EntryResult,
) -> safety::Result<()> {
    if result.bytes != size || file.metadata()?.len() != size {
        return Err(safety::changed(
            "Native stage size differs from the approved SFTP size",
        ));
    }
    if let Some(digest) = digest {
        verify_checksum(file, digest, cancel)?;
        result.checksum_verified = true;
    }
    preserve_timestamps(file, expected, result)?;
    Ok(())
}

fn verify_checksum(file: &mut File, expected: Sha256, cancel: &AtomicBool) -> safety::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut actual = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    loop {
        fs::check_cancelled(cancel)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        actual.update(&buffer[..count]);
    }
    if actual.finalize() != expected.finalize() {
        return Err(safety::changed(
            "Native stage SHA-256 differs from the SFTP stream",
        ));
    }
    Ok(())
}

fn preserve_timestamps(
    file: &File,
    expected: &FileAttributes,
    result: &mut EntryResult,
) -> safety::Result<()> {
    let accessed = expected.atime.map(native_time);
    let modified = expected.mtime.map(native_time);
    if accessed.is_none() || modified.is_none() {
        result.note("The SFTP server omitted one or more file timestamps.");
    }
    if let Err(error) = file.set_times(file_times(accessed, modified)) {
        return metadata_error(error, result);
    }
    let actual = file.metadata()?;
    if accessed.is_some_and(|time| actual.accessed().ok() != Some(time))
        || modified.is_some_and(|time| actual.modified().ok() != Some(time))
    {
        result.note("The native filesystem did not preserve the exact SFTP timestamps.");
    }
    Ok(())
}

fn file_times(accessed: Option<SystemTime>, modified: Option<SystemTime>) -> FileTimes {
    let mut times = FileTimes::new();
    if let Some(time) = accessed {
        times = times.set_accessed(time);
    }
    if let Some(time) = modified {
        times = times.set_modified(time);
    }
    times
}

fn metadata_error(error: io::Error, result: &mut EntryResult) -> safety::Result<()> {
    if error.kind() != io::ErrorKind::Unsupported {
        return Err(error.into());
    }
    result.note(&format!("Native metadata is unsupported. {error}"));
    Ok(())
}

fn native_time(seconds: u32) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.into())
}

fn regular_size(expected: &FileAttributes) -> safety::Result<u64> {
    if expected.file_type() != FileType::File {
        return Err(unsupported("SFTP source is not a verified regular file"));
    }
    expected
        .size
        .ok_or_else(|| unsupported("SFTP source size was unavailable"))
}

struct NativeWriter<'a, F> {
    file: &'a mut File,
    digest: Option<Sha256>,
    bytes: &'a mut u64,
    cancel: &'a AtomicBool,
    progress: F,
}

impl<F: FnMut(u64) + Unpin> AsyncWrite for NativeWriter<'_, F> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        input: &[u8],
    ) -> Poll<io::Result<usize>> {
        fs::check_cancelled(self.cancel)?;
        let count = self.file.write(&input[..input.len().min(CHUNK)])?;
        if let Some(digest) = &mut self.digest {
            digest.update(&input[..count]);
        }
        *self.bytes += count as u64;
        let bytes = *self.bytes;
        (self.progress)(bytes);
        Poll::Ready(Ok(count))
    }

    fn poll_flush(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.file.flush())
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(context)
    }
}

#[cfg(test)]
mod tests;
