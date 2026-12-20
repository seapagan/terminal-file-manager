use super::*;

pub(super) async fn write_owned_stage(
    sftp: &RawSftpSession,
    path: &SftpString,
    pending: &mut Pending<'_>,
    finish: impl AsyncFnOnce(&SftpHandle, &mut Pending<'_>) -> Result<Seal, SftpMutation>,
) -> Result<Seal, SftpMutation> {
    pending.check_stopping()?;
    pending.progress.state = SftpWriterState::CreateUnconfirmed;
    let opened = pending
        .request(
            SftpRequest::Open,
            sftp.open(
                path.clone(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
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
            pending.stage_to_close = Some(handle);
            Err(error)
        }
    }
}

pub(super) async fn seal_writer(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    write: StageWrite,
    digest: Option<sha2::digest::Output<Sha256>>,
    pending: &mut Pending<'_>,
) -> Result<Seal, SftpMutation> {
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
        digest,
        attributes,
        verification: SftpVerification {
            checksum_verified: false,
            metadata_supported,
            file_synced: write.sync,
        },
    })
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
