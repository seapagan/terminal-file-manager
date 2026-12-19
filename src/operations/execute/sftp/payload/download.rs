use super::*;

pub(in crate::operations::execute::sftp) async fn download(
    worker: &mut Worker<'_>,
    source: &SftpPath,
    expected: &FileAttributes,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    let mut session = super::transport::SessionTransport::single(worker.session);
    download_leaf(
        worker,
        &mut session,
        source,
        expected,
        destination,
        previous,
        result,
    )
    .await
}

pub(in crate::operations::execute::sftp) async fn download_leaf(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &FileAttributes,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    fs::check_cancelled(worker.cancel())?;
    if expected.file_type() == FileType::Symlink {
        require_link_checksum_supported(worker)?;
        return download_link(
            worker,
            transport,
            source,
            expected,
            destination,
            previous,
            result,
        )
        .await;
    }
    let size = regular_size(expected)?;
    safety::destination_matches(destination, previous)?;
    let mut stage = OwnedStage::create(destination, None)?;
    let transfer = download_stage(
        worker, transport, source, expected, &mut stage, size, result,
    )
    .await;
    let committed =
        transfer.and_then(|()| commit_download(worker, &mut stage, destination, previous, result));
    finish_download(stage, committed, result)
}

#[cfg(unix)]
async fn download_link(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &SftpPath,
    expected: &FileAttributes,
    destination: &Path,
    previous: Option<&Entry>,
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    use russh_sftp::protocol::SftpString;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    safety::destination_matches(destination, previous)?;
    check_remote_source(worker, transport, source, expected).await?;
    let target = transport
        .read_link(source)
        .await
        .map_err(|error| worker.remote_error(error))?;
    let mut entry = Entry::from_sftp_metadata(
        SftpString::from(source.as_bytes()),
        SftpString::from(source.filename()),
        expected.clone(),
        0,
    );
    entry.link_target = Some(Path::new(OsStr::from_bytes(target.as_bytes())).to_owned());
    let mut stage = OwnedStage::create(destination, Some(&entry))?;
    let committed = async {
        claim_download(worker, &stage)?;
        verify_link_stage(&mut stage, target.as_bytes())?;
        progress(worker, result, Stage::Verified);
        check_remote_source(worker, transport, source, expected).await?;
        let current = transport
            .read_link(source)
            .await
            .map_err(|error| worker.remote_error(error))?;
        if current != target {
            return Err(safety::changed(
                "SFTP symlink target changed before publication",
            ));
        }
        commit_download(worker, &mut stage, destination, previous, result)
    }
    .await;
    finish_download(stage, committed, result)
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
    _: &FileAttributes,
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
    result: &mut EntryResult,
) -> safety::Result<Entry> {
    let (phase, last_acknowledged) = match &committed {
        Err(error) if error.outcome == Outcome::OutcomeUnknown => (
            SftpRecoveryPhase::Publication,
            Some(SftpRecoveryPhase::StageVerified),
        ),
        Ok(_) => (
            SftpRecoveryPhase::StageCleanup,
            Some(SftpRecoveryPhase::Publication),
        ),
        Err(error) if error.outcome == Outcome::CopiedSourceRetained => (
            SftpRecoveryPhase::StageCleanup,
            Some(SftpRecoveryPhase::Publication),
        ),
        Err(_) => (SftpRecoveryPhase::StageCleanup, None),
    };
    let path = if phase == SftpRecoveryPhase::StageCleanup {
        stage.path.parent().expect("owned stage root")
    } else {
        &stage.path
    };
    let path = OperationPath::Local(path.to_owned());
    stage.finish(committed).inspect_err(|error| {
        if error.outcome == Outcome::OutcomeUnknown {
            result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
                stage: Some(path),
                phase,
                last_acknowledged,
                writer: SftpWriterState::Closed,
                acknowledged_bytes: result.bytes,
            })));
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
    claim_download(worker, stage)?;
    check_remote_source(worker, transport, source, expected).await?;
    let file = stage.file.as_mut().expect("regular owned stage");
    let digest = stream_download(worker, transport, source, size, file, result).await?;
    verify_download(file, expected, size, digest, worker.cancel(), result)?;
    stage.seal()?;
    progress(worker, result, Stage::Verified);
    check_remote_source(worker, transport, source, expected).await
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
    result: &EntryResult,
) -> safety::Result<Entry> {
    fs::check_cancelled(worker.cancel())?;
    safety::destination_matches(destination, previous)?;
    if let Err(error) = stage.commit(destination, previous.is_some()) {
        if error.outcome == Outcome::Failed {
            safety::destination_matches(destination, previous)?;
        }
        return Err(error);
    }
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
    worker.check_source_parents(source).await?;
    match transport.stat(source).await {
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
    let (cancel, notify) = worker.stream_context();
    let progress = reading_progress(notify, result);
    let mut sink = NativeWriter {
        file,
        digest,
        bytes: &mut result.bytes,
        cancel,
        progress,
    };
    let transfer = transport.read(source, size, &mut sink, cancel).await;
    if let Err(error) = transfer {
        drop(sink);
        return Err(worker.remote_error(error));
    }
    sink.file.flush()?;
    Ok(sink.digest)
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
    apply_native_metadata(file, expected, result)?;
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

fn apply_native_metadata(
    file: &File,
    expected: &FileAttributes,
    result: &mut EntryResult,
) -> safety::Result<()> {
    apply_native_permissions(file, expected.permissions, result)?;
    let accessed = expected.atime.map(native_time);
    let modified = expected.mtime.map(native_time);
    if accessed.is_none() || modified.is_none() {
        note(
            result,
            "The SFTP server omitted one or more file timestamps.",
        );
    }
    if let Err(error) = file.set_times(file_times(accessed, modified)) {
        return metadata_error(error, result);
    }
    let actual = file.metadata()?;
    if accessed.is_some_and(|time| actual.accessed().ok() != Some(time))
        || modified.is_some_and(|time| actual.modified().ok() != Some(time))
    {
        note(
            result,
            "The native filesystem did not preserve the exact SFTP timestamps.",
        );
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

#[cfg(unix)]
fn apply_native_permissions(
    file: &File,
    mode: Option<u32>,
    result: &mut EntryResult,
) -> safety::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(mode) = mode.map(|mode| mode & 0o777) else {
        note(result, "The SFTP server omitted Unix permission bits.");
        return Ok(());
    };
    if let Err(error) = file.set_permissions(std::fs::Permissions::from_mode(mode)) {
        return metadata_error(error, result);
    }
    if file.metadata()?.permissions().mode() & 0o777 != mode {
        return Err(safety::changed(
            "Native stage permissions differ from the request",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_native_permissions(
    _: &File,
    _: Option<u32>,
    result: &mut EntryResult,
) -> safety::Result<()> {
    note(
        result,
        "Unix permission bits cannot be preserved on this native platform.",
    );
    Ok(())
}

fn metadata_error(error: io::Error, result: &mut EntryResult) -> safety::Result<()> {
    if error.kind() != io::ErrorKind::Unsupported {
        return Err(error.into());
    }
    note(result, &format!("Native metadata is unsupported. {error}"));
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
