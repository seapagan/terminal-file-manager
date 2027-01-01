use super::*;
use crate::ssh::sftp::primitives::stage_digest;
use russh_sftp::{protocol::Packet, ser};
use serde::Serialize;

const COPY_DATA: &str = "copy-data";
// Bound server work between acknowledgements and cancellation checks.
const COPY_BLOCK: u64 = 8 * 1024 * 1024;

impl Session {
    /// Stage a regular file using the approved route on a single SFTP channel.
    ///
    /// # Errors
    /// Reports unqualified capabilities, changed evidence, rejected requests or
    /// uncertainty about a sent request. Failure does not select another route.
    pub(crate) async fn stage_sftp_copy(
        &self,
        source: &[u8],
        expected: &FileAttributes,
        (destination, path): (&[u8], &[u8]),
        options: SftpStageOptions,
        streamed: bool,
        control: (Option<oneshot::Receiver<()>>, ProgressObserver<'_>),
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        self.validate_mutation_path(source)
            .and_then(|()| self.validate_mutation_path(destination))
            .map_err(|error| stage_failure(destination.into(), WriterProgress::default(), error))?;
        self.validate_mutation_path(path)
            .map_err(|error| stage_failure(path.into(), WriterProgress::default(), error))?;
        let path = SftpString::from(path);
        let source = SftpString::from(source);
        let (result, progress) = self
            .sftp_mutation(control, async |sftp, version, limits, pending| {
                let size = qualify(version, source.as_bytes(), expected, destination, streamed)?;
                let write = StageWrite {
                    size,
                    limits,
                    options,
                    sync: advertised(version, extensions::FSYNC),
                    verify_handle: true,
                    reopen_for_metadata: options.reopen_for_metadata(self),
                };
                let copy = CopySource {
                    path: &source,
                    expected,
                    streamed,
                    reader: None,
                    win32: self.is_win32_openssh(),
                };
                copy.stage(sftp, destination, &path, write, pending).await
            })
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

pub(super) fn stage_failure(
    path: SftpString,
    progress: WriterProgress,
    error: SftpMutation,
) -> SftpStageFailure {
    SftpStageFailure {
        stage_removed: progress.stage_removed,
        receipt: progress.receipt,
        path,
        writer: progress.state,
        acknowledged_bytes: progress.bytes,
        error,
    }
}

fn qualify(
    version: &Version,
    source: &[u8],
    expected: &FileAttributes,
    destination: &[u8],
    streamed: bool,
) -> Result<u64, SftpMutation> {
    parent(source)?;
    if source == destination || expected.file_type() != FileType::File {
        return Err(invalid("SFTP copy requires a distinct regular-file source"));
    }
    if !streamed && !advertised(version, COPY_DATA) {
        return Err(SftpMutation::Failed(io::Error::new(
            io::ErrorKind::Unsupported,
            "The mutation channel does not advertise SFTP copy-data version 1",
        )));
    }
    expected
        .size
        .ok_or_else(|| invalid("SFTP copy requires a known source size"))
}

pub(super) struct CopySource<'a> {
    pub(super) path: &'a SftpString,
    pub(super) expected: &'a FileAttributes,
    pub(super) streamed: bool,
    pub(super) reader: Option<(&'a RawSftpSession, Limits)>,
    pub(super) win32: bool,
}

impl CopySource<'_> {
    pub(super) async fn stage(
        &self,
        sftp: &RawSftpSession,
        destination: &[u8],
        path: &SftpString,
        write: StageWrite,
        pending: &mut Pending<'_>,
    ) -> Result<(FileAttributes, SftpVerification, guards::Destination), SftpMutation> {
        let parents = guards::Parents::capture(self.reader(sftp), self.path.as_bytes()).await?;
        let guards = guards::Destination::capture(sftp, destination).await?;
        let seal = self
            .copy_payload(sftp, path, &guards, &parents, write, pending)
            .await?;
        let (attrs, verification) = self
            .verify_copy(sftp, path, &parents, write, seal, pending)
            .await?;
        guards.validate_parent(sftp).await?;
        pending.check_stopping()?;
        Ok((attrs, verification, guards))
    }

    async fn verify_copy(
        &self,
        sftp: &RawSftpSession,
        path: &SftpString,
        parents: &guards::Parents,
        write: StageWrite,
        seal: Seal,
        pending: &mut Pending<'_>,
    ) -> Result<(FileAttributes, SftpVerification), SftpMutation> {
        pending.check_stopping()?;
        self.validate_source_path(sftp, parents).await?;
        let verified = verify_stage(sftp, path, write, seal).await;
        let evidence = pending.observed(SftpRequest::StageInspection, verified)?;
        if write.options.checksum {
            self.validate_source_path(sftp, parents).await?;
        }
        Ok(evidence)
    }

    async fn copy_payload(
        &self,
        sftp: &RawSftpSession,
        path: &SftpString,
        guards: &guards::Destination,
        parents: &guards::Parents,
        write: StageWrite,
        pending: &mut Pending<'_>,
    ) -> Result<Seal, SftpMutation> {
        let reader = self.reader(sftp);
        self.validate_source_path(sftp, parents).await?;
        pending.check_stopping()?;
        let source = source_request(
            "SFTP copy source open",
            reader.open(
                self.path.clone(),
                OpenFlags::READ,
                FileAttributes::default(),
            ),
        )
        .await?
        .handle;
        let result = self
            .copy_open(sftp, &source, path, guards, write, pending)
            .await;
        let closed = timeout(DISCONNECT_TIMEOUT, reader.close(source)).await;
        let seal = result?;
        closed
            .map_err(|_| SftpMutation::Failed(timed_out("SFTP copy source close")))?
            .map_err(|error| SftpMutation::Failed(sftp_error("SFTP copy source close", error)))?;
        Ok(seal)
    }

    async fn copy_open(
        &self,
        sftp: &RawSftpSession,
        source: &SftpHandle,
        path: &SftpString,
        guards: &guards::Destination,
        write: StageWrite,
        pending: &mut Pending<'_>,
    ) -> Result<Seal, SftpMutation> {
        let reader = self.reader(sftp);
        self.verify_handle(reader, source).await?;
        guards.validate_parent(sftp).await?;
        write_owned_stage(
            sftp,
            path,
            (write, Some(guards.parents())),
            pending,
            async |stage, pending| {
                if self.reader.is_none() && source == stage {
                    return Err(invalid(
                        "SFTP copy source and stage returned the same handle",
                    ));
                }
                if self.streamed {
                    stream_bytes(
                        (reader, self.read_limits(write.limits)),
                        sftp,
                        source,
                        stage,
                        write,
                        pending,
                    )
                    .await?;
                } else {
                    copy_data(sftp, source, stage, write.size, pending).await?;
                }
                pending.verifying();
                self.verify_handle(reader, source).await?;
                let digest = self.checksum_source(reader, source, write, pending).await?;
                seal_writer(sftp, stage, write.initial(), digest, pending).await
            },
        )
        .await
    }

    async fn checksum_source(
        &self,
        reader: &RawSftpSession,
        source: &SftpHandle,
        write: StageWrite,
        pending: &Pending<'_>,
    ) -> Result<Option<sha2::digest::Output<Sha256>>, SftpMutation> {
        if !write.options.checksum {
            return Ok(None);
        }
        pending.check_stopping()?;
        self.verify_path(reader).await?;
        let digest = stage_digest(
            reader,
            source,
            write.size,
            self.read_limits(write.limits),
            pending.stopping,
        )
        .await
        .map_err(SftpMutation::Failed)?;
        self.verify_handle(reader, source).await?;
        Ok(Some(digest))
    }

    fn reader<'a>(&'a self, destination: &'a RawSftpSession) -> &'a RawSftpSession {
        self.reader.map_or(destination, |(source, _)| source)
    }

    fn read_limits(&self, destination: Limits) -> Limits {
        self.reader.map_or(destination, |(_, limits)| limits)
    }

    async fn validate_source_path(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
    ) -> Result<(), SftpMutation> {
        let reader = self.reader(sftp);
        parents.validate(reader).await?;
        self.verify_path(reader).await
    }

    async fn verify_path(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        let actual = stage_attributes(sftp, self.path).await?;
        self.verify_stamp(same_stage(self.expected, &actual))
    }

    async fn verify_handle(
        &self,
        sftp: &RawSftpSession,
        handle: &SftpHandle,
    ) -> Result<(), SftpMutation> {
        let observed = source_request("SFTP copy source FSTAT", sftp.fstat(handle)).await?;
        self.verify_stamp(same_read_handle(self.expected, &observed.attrs, self.win32))
    }

    fn verify_stamp(&self, matches: bool) -> Result<(), SftpMutation> {
        if matches {
            Ok(())
        } else {
            Err(invalid("SFTP copy source changed since approval"))
        }
    }
}

async fn source_request<T>(
    operation: &'static str,
    request: impl Future<Output = Result<T, Error>>,
) -> Result<T, SftpMutation> {
    timeout(CONNECT_TIMEOUT, request)
        .await
        .map_err(|_| SftpMutation::Failed(timed_out(operation)))?
        .map_err(|error| SftpMutation::Failed(sftp_error(operation, error)))
}

async fn stream_bytes(
    (reader, read_limits): (&RawSftpSession, Limits),
    sftp: &RawSftpSession,
    source: &SftpHandle,
    stage: &SftpHandle,
    write: StageWrite,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    let chunk =
        payload::read_chunk(read_limits).min(write_chunk(write.limits, stage.as_bytes().len()));
    if chunk == 0 && write.size != 0 {
        return Err(invalid(
            "SFTP packet limit leaves no room for streamed copy data",
        ));
    }
    while pending.progress.bytes < write.size {
        pending.check_stopping()?;
        let offset = pending.progress.bytes;
        let lengths = payload::lengths(write.size - offset, chunk);
        let chunks = payload::read_window(reader, source, offset, lengths, Some(pending.stopping))
            .await
            .map_err(SftpMutation::Failed)?;
        pending.write_window(sftp, stage, chunks).await?;
    }
    Ok(())
}

#[derive(Serialize)]
struct CopyData<'a> {
    source: &'a SftpHandle,
    source_offset: u64,
    length: u64,
    stage: &'a SftpHandle,
    stage_offset: u64,
}

async fn copy_data(
    sftp: &RawSftpSession,
    source: &SftpHandle,
    stage: &SftpHandle,
    size: u64,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    while pending.progress.bytes < size {
        let offset = pending.progress.bytes;
        let length = (size - offset).min(COPY_BLOCK);
        let request = CopyData {
            source,
            source_offset: offset,
            length,
            stage,
            stage_offset: offset,
        };
        let payload = ser::to_bytes(&request)
            .map_err(|error| SftpMutation::Failed(io::Error::other(error)))?;
        pending
            .request(SftpRequest::CopyData, async {
                match sftp.extended(COPY_DATA, payload.to_vec()).await? {
                    Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
                    Packet::Status(status) => Err(status.into()),
                    _ => Err(Error::UnexpectedPacket),
                }
            })
            .await?;
        pending.acknowledged(length);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::peer as copy_peer;
