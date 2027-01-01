use super::*;

#[derive(Clone, Copy)]
pub(super) struct StageWrite {
    pub(super) size: u64,
    pub(super) limits: Limits,
    pub(super) options: SftpStageOptions,
    pub(super) sync: bool,
    pub(super) verify_handle: bool,
    pub(super) reopen_for_metadata: bool,
}

pub(super) struct Seal {
    pub(super) verification: SftpVerification,
    pub(super) attributes: Option<FileAttributes>,
}

impl SftpStageOptions {
    pub(super) fn reopen_for_metadata(self, session: &Session) -> bool {
        self.checksum && self.times.is_some() && session.is_win32_openssh()
    }
}

impl StageWrite {
    pub(super) fn initial(mut self) -> Self {
        if self.reopen_for_metadata {
            self.options.mode = None;
            self.options.times = None;
            self.sync = false;
            self.verify_handle = true;
        }
        self
    }
}

pub(super) async fn write_owned_stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    (write, parents): (StageWrite, Option<&guards::Parents>),
    pending: &mut Pending<'_>,
    finish: impl AsyncFnOnce(&SftpHandle, &mut Pending<'_>) -> Result<Seal, SftpMutation>,
) -> Result<Seal, SftpMutation> {
    let extra_parents = if write.reopen_for_metadata && parents.is_none() {
        Some(guards::Parents::capture(sftp, path.as_bytes()).await?)
    } else {
        None
    };
    let handle = create_stage(sftp, path, write.options.checksum, pending).await?;
    let result = finish(&handle, pending).await;
    let seal = close_writer(sftp, handle, (path, parents), pending, result).await?;
    if let Some(guard) = parents.or(extra_parents.as_ref())
        && write.reopen_for_metadata
    {
        guard.validate(sftp).await?;
        return reopen_metadata(sftp, path, (write, parents), pending, seal).await;
    }
    Ok(seal)
}

async fn create_stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    checksum: bool,
    pending: &mut Pending<'_>,
) -> Result<SftpHandle, SftpMutation> {
    pending.check_stopping()?;
    pending.progress.state = SftpWriterState::CreateUnconfirmed;
    let mut flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    if checksum {
        flags |= OpenFlags::READ;
    }
    let opened = pending
        .request(
            SftpRequest::Open,
            sftp.open(
                path.clone(),
                flags,
                FileAttributes {
                    permissions: Some(0o600),
                    ..Default::default()
                },
            ),
        )
        .await;
    if matches!(&opened, Err(SftpMutation::Failed(_))) {
        pending.progress.state = SftpWriterState::Absent;
    }
    let handle = opened?.handle;
    pending.progress.state = SftpWriterState::Open;
    Ok(handle)
}

async fn close_writer(
    sftp: &RawSftpSession,
    handle: SftpHandle,
    (path, parents): (&SftpString, Option<&guards::Parents>),
    pending: &mut Pending<'_>,
    result: Result<Seal, SftpMutation>,
) -> Result<Seal, SftpMutation> {
    match result {
        Ok(verified) => {
            pending.close(sftp, handle).await?;
            Ok(verified)
        }
        Err(error) => {
            let owned = parents
                .filter(|_| pending.progress.receipt.unresolved().is_none())
                .map(|parents| (path.clone(), parents.clone()));
            pending.stage_to_close = Some(FailedWriter { handle, owned });
            Err(error)
        }
    }
}

async fn reopen_metadata(
    sftp: &RawSftpSession,
    path: &SftpString,
    (mut write, cleanup): (StageWrite, Option<&guards::Parents>),
    pending: &mut Pending<'_>,
    mut seal: Seal,
) -> Result<Seal, SftpMutation> {
    // Win32 OpenSSH implements timestamp FSETSTAT by reopening the name
    // with write sharing. Its read/write checksum handle forbids that open.
    let checksum_verified = seal.verification.checksum_verified;
    seal.verification.metadata_supported = false;
    let named = verify_stage(sftp, path, write, seal).await;
    let (named, _) = pending.observed(SftpRequest::StageInspection, named)?;
    let handle = pending
        .request(
            SftpRequest::Open,
            sftp.open(path.clone(), OpenFlags::WRITE, FileAttributes::default()),
        )
        .await?
        .handle;
    pending.progress.state = SftpWriterState::Open;
    let opened = stage_fstat(sftp, &handle, pending).await.and_then(|attrs| {
        if same_stage_stamp(&named, &attrs) {
            Ok(())
        } else {
            Err(invalid(
                "SFTP metadata writer differs from the verified stage",
            ))
        }
    });
    let (result, owned) = match opened {
        Ok(()) => {
            write.verify_handle = true;
            let result = seal_writer(sftp, &handle, write, None, pending).await;
            (result, cleanup)
        }
        Err(error) => (Err(error), None),
    };
    let mut seal = close_writer(sftp, handle, (path, owned), pending, result).await?;
    seal.verification.checksum_verified = checksum_verified;
    Ok(seal)
}

pub(super) struct FailedWriter {
    handle: SftpHandle,
    owned: Option<(SftpString, guards::Parents)>,
}

impl FailedWriter {
    pub(super) async fn finish(self, sftp: &RawSftpSession, pending: &mut Pending<'_>) {
        let mut errors = Vec::new();
        let cleanup = self.cleanup(sftp, pending, &mut errors);
        match timeout(DISCONNECT_TIMEOUT, cleanup).await {
            Ok(Ok(())) => {}
            Ok(Err(SftpMutation::Failed(error) | SftpMutation::OutcomeUnknown { error, .. })) => {
                errors.push(error)
            }
            Err(_) => errors.push(timed_out("SFTP writer cleanup timed out")),
        }
        if !errors.is_empty() {
            pending.progress.receipt.cleanup_errors = Some(errors.into());
        }
    }

    async fn cleanup(
        self,
        sftp: &RawSftpSession,
        pending: &mut Pending<'_>,
        errors: &mut Vec<io::Error>,
    ) -> Result<(), SftpMutation> {
        let before = if self.owned.is_some() {
            // Still try CLOSE if the ownership observation fails, but never remove by name alone.
            timeout(DISCONNECT_TIMEOUT / 4, sftp.fstat(self.handle.clone()))
                .await
                .map_err(|_| timed_out("SFTP cleanup FSTAT timed out"))
                .and_then(|reply| reply.map_err(|error| sftp_error("SFTP cleanup FSTAT", error)))
                .map_err(|error| errors.push(error))
                .ok()
                .map(|reply| reply.attrs)
        } else {
            None
        };
        pending.close(sftp, self.handle).await?;
        if let (Some((path, parents)), Some(before)) = (self.owned, before) {
            remove_partial(sftp, path, parents, before, pending).await?;
            pending.progress.stage_removed = true;
        }
        Ok(())
    }
}

async fn remove_partial(
    sftp: &RawSftpSession,
    path: SftpString,
    parents: guards::Parents,
    before: FileAttributes,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    parents.validate(sftp).await?;
    let current = stage_attributes(sftp, &path).await?;
    if current.file_type() != FileType::File
        || before.size.is_none()
        || !same_stage_stamp(&before, &current)
    {
        return Err(invalid("Private stage no longer matches the closed writer"));
    }
    pending
        .request(SftpRequest::StageRemove, sftp.remove(path))
        .await?;
    Ok(())
}

pub(super) async fn seal_writer(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    write: StageWrite,
    digest: Option<sha2::digest::Output<Sha256>>,
    pending: &mut Pending<'_>,
) -> Result<Seal, SftpMutation> {
    if let Some(expected) = digest {
        let observed = verify_checksum(sftp, handle, write, expected, pending.stopping).await;
        pending.observed(SftpRequest::Checksum, observed)?;
    }
    let metadata_supported = apply_attributes(sftp, handle, write.options, pending).await?;
    if write.sync {
        pending
            .request(SftpRequest::Fsync, sftp.fsync(handle))
            .await?;
    }
    let attributes = if write.verify_handle {
        Some(stage_fstat(sftp, handle, pending).await?)
    } else {
        None
    };
    Ok(Seal {
        attributes,
        verification: SftpVerification {
            checksum_verified: digest.is_some(),
            metadata_supported,
            file_synced: write.sync,
        },
    })
}

async fn stage_fstat(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    pending: &mut Pending<'_>,
) -> Result<FileAttributes, SftpMutation> {
    Ok(pending
        .request(SftpRequest::StageFstat, sftp.fstat(handle))
        .await?
        .attrs)
}

async fn verify_checksum(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    write: StageWrite,
    expected: sha2::digest::Output<Sha256>,
    stopping: &AtomicBool,
) -> Result<(), SftpMutation> {
    crate::fs::check_cancelled(stopping).map_err(SftpMutation::Failed)?;
    let actual =
        super::super::primitives::stage_digest(sftp, handle, write.size, write.limits, stopping)
            .await
            .map_err(SftpMutation::Failed)?;
    if actual != expected {
        return Err(invalid("SFTP stage checksum did not match the source"));
    }
    Ok(())
}

async fn apply_attributes(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    options: SftpStageOptions,
    pending: &mut Pending<'_>,
) -> Result<bool, SftpMutation> {
    if options.mode.is_none() && options.times.is_none() {
        return Ok(true);
    }
    let attrs = FileAttributes {
        permissions: options.mode.map(|mode| mode & 0o777),
        atime: options.times.map(|(access, _)| access),
        mtime: options.times.map(|(_, modified)| modified),
        ..Default::default()
    };
    match pending
        .request(SftpRequest::StageMetadata, sftp.fsetstat(handle, attrs))
        .await
    {
        Ok(_) => Ok(true),
        Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Unsupported => Ok(false),
        Err(error) => Err(error),
    }
}
