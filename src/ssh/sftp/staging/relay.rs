use super::{
    copy::{CopySource, stage_failure},
    *,
};
use crate::ssh::{
    channels::transport_closed,
    sftp::{OpenedSession, cancellation},
};

impl Session {
    pub(crate) async fn stage_sftp_relay(
        &self,
        source: (&Session, &[u8], &FileAttributes),
        (destination, path): (&[u8], &[u8]),
        options: SftpStageOptions,
        (mut cancelled, report): (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        let (reader, source_path, expected) = source;
        let failed = |error| stage_failure(destination.into(), WriterProgress::default(), error);
        let size = expected
            .size
            .filter(|_| expected.file_type() == FileType::File)
            .ok_or_else(|| {
                failed(invalid(
                    "SFTP relay requires a regular file with a known size",
                ))
            })?;
        reader.validate_mutation_path(source_path).map_err(failed)?;
        self.validate_mutation_path(destination).map_err(failed)?;
        self.validate_mutation_path(path).map_err(failed)?;
        let path = SftpString::from(path);
        let (source_channel, destination_channel) = acquire_pair(reader, self, &mut cancelled)
            .await
            .map_err(|error| failed(SftpMutation::Failed(error)))?;
        let request = RelayStage {
            source: SftpString::from(source_path),
            expected,
            destination,
            path: &path,
            size,
            options,
        };
        let (result, progress) = request
            .run(
                (reader, source_channel),
                (self, destination_channel),
                (cancelled, report),
            )
            .await;
        let (attributes, verification, guards) =
            result.map_err(|error| stage_failure(path.clone(), progress, error))?;
        Ok(SftpStage {
            session: self,
            path,
            attributes,
            verification,
            guards: Some(guards),
            link_target: None,
        })
    }
}

struct RelayStage<'a> {
    source: SftpString,
    expected: &'a FileAttributes,
    destination: &'a [u8],
    path: &'a SftpString,
    size: u64,
    options: SftpStageOptions,
}

type StageResult = (FileAttributes, SftpVerification, guards::Destination);

impl RelayStage<'_> {
    async fn run(
        &self,
        source: (&Session, OpenedSession),
        destination: (&Session, OpenedSession),
        (mut cancelled, report): (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> (Result<StageResult, SftpMutation>, WriterProgress) {
        let (stop_setup, setup) = oneshot::channel();
        let (stop_copy, copy) = oneshot::channel();
        let copying = AtomicBool::new(false);
        let relay = self.exchange(source, destination, setup, &copying, (Some(copy), report));
        tokio::pin!(relay);
        tokio::select! {
            biased;
            () = cancellation(&mut cancelled) => {
                // Once copying starts only the writer may drain pending mutations.
                let stop = if copying.load(Ordering::Relaxed) { stop_copy } else { stop_setup };
                let _ = stop.send(());
                relay.await
            }
            result = &mut relay => result,
        }
    }

    async fn exchange(
        &self,
        source: (&Session, OpenedSession),
        destination: (&Session, OpenedSession),
        setup: oneshot::Receiver<()>,
        copying: &AtomicBool,
        control: (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> (Result<StageResult, SftpMutation>, WriterProgress) {
        let (reader, source_channel) = source;
        let (writer, channel) = destination;
        let mut pending_writer = Some(channel);
        let mut receipt = None;

        let transport = reader
            .exchange_sftp(
                source_channel,
                Work::Bulk,
                true,
                (&mut Some(setup), None),
                async |stream| {
                    let mut sftp = RawSftpSession::new(stream);
                    let version = sftp
                        .init()
                        .await
                        .map_err(|error| sftp_error("SFTP relay source initialization", error))?;
                    let limits = mutation_limits(&mut sftp, &version).await?;
                    let opened = pending_writer.take().expect("relay destination channel");
                    copying.store(true, Ordering::Relaxed);
                    receipt = Some(
                        self.copy(
                            (&sftp, limits),
                            writer,
                            opened,
                            control,
                            reader.is_win32_openssh(),
                        )
                        .await,
                    );
                    sftp.close_session()
                        .map_err(|error| sftp_error("SFTP relay source close", error))
                },
            )
            .await;
        if let Some(opened) = pending_writer {
            let _ = writer.finish_sftp(opened, None, Ok(())).await;
        }
        // Once the writer has a receipt, source subsystem teardown cannot
        // erase its acknowledged or uncertain mutation evidence.
        receipt.unwrap_or_else(|| {
            let error = transport.expect_err("missing relay receipt");
            (Err(SftpMutation::Failed(error)), WriterProgress::default())
        })
    }

    async fn copy(
        &self,
        reader: (&RawSftpSession, Limits),
        writer: &Session,
        opened: OpenedSession,
        control: (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
        win32: bool,
    ) -> (Result<StageResult, SftpMutation>, WriterProgress) {
        let copy = CopySource {
            path: &self.source,
            expected: self.expected,
            streamed: true,
            reader: Some(reader),
            win32,
        };
        writer
            .sftp_mutation_on(opened, control, async |sftp, version, limits, pending| {
                let write = StageWrite {
                    size: self.size,
                    limits,
                    options: self.options,
                    sync: advertised(version, extensions::FSYNC),
                    verify_handle: true,
                    reopen_for_metadata: self.options.reopen_for_metadata(writer),
                };
                copy.stage(sftp, self.destination, self.path, write, pending)
                    .await
            })
            .await
    }
}

async fn acquire_pair(
    source: &Session,
    destination: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> io::Result<(OpenedSession, OpenedSession)> {
    // Both jobs compare the same live session allocations. The job leases keep
    // them stable while channels are acquired and the transfer is running.
    let source_order = std::ptr::from_ref(source).addr();
    let destination_order = std::ptr::from_ref(destination).addr();
    if source_order == destination_order {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SFTP relay needs two sessions",
        ));
    }
    let source_first = source_order < destination_order;
    let (first, second) = if source_first {
        (source, destination)
    } else {
        (destination, source)
    };
    let opened = tokio::select! {
        biased;
        () = second.opens.retired() => return Err(transport_closed()),
        opened = first.acquire_sftp(Work::Bulk, cancelled) => opened?,
    };
    let (opened, other) = acquire_second((first, opened), second, cancelled).await?;
    if source_first {
        Ok((opened, other))
    } else {
        Ok((other, opened))
    }
}

async fn acquire_second(
    (first, opened): (&Session, OpenedSession),
    second: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> io::Result<(OpenedSession, OpenedSession)> {
    // The first slot is held while the second is acquired.
    let other = tokio::select! {
        biased;
        () = first.opens.retired() => Err(transport_closed()),
        result = second.acquire_sftp_bounded(Work::Bulk, cancelled) => result,
    };
    match other {
        Ok(other) => Ok((opened, other)),
        Err(error) => first.finish_sftp(opened, None, Err(error)).await,
    }
}

#[cfg(test)]
mod tests;
