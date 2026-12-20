use super::*;

pub(super) async fn write_owned_stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    (checksum, parents): (bool, Option<&guards::Parents>),
    pending: &mut Pending<'_>,
    finish: impl AsyncFnOnce(&SftpHandle, &mut Pending<'_>) -> Result<Seal, SftpMutation>,
) -> Result<Seal, SftpMutation> {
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
    let result = finish(&handle, pending).await;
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

pub(super) struct FailedWriter {
    handle: SftpHandle,
    owned: Option<(SftpString, guards::Parents)>,
}

impl FailedWriter {
    pub(super) async fn finish(self, sftp: &RawSftpSession, pending: &mut Pending<'_>) {
        let before = if self.owned.is_some() {
            timeout(DISCONNECT_TIMEOUT / 4, sftp.fstat(self.handle.clone()))
                .await
                .ok()
                .and_then(Result::ok)
                .map(|reply| reply.attrs)
        } else {
            None
        };
        if pending.close(sftp, self.handle).await.is_err() {
            return;
        }
        if let (Some((path, parents)), Some(before)) = (self.owned, before) {
            pending.progress.stage_removed =
                self::remove_partial(sftp, path, parents, before, pending)
                    .await
                    .is_ok();
        }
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
        Some(
            pending
                .request(SftpRequest::StageFstat, sftp.fstat(handle))
                .await?
                .attrs,
        )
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
