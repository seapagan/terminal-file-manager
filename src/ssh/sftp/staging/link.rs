use super::*;
use crate::ssh::SymlinkOrder;

impl Session {
    /// Create a symlink at a caller-reserved private sibling of the destination.
    ///
    /// Success requires acknowledged creation and the exact target in READLINK.
    /// The stage has no file payload, applied metadata, or file CLOSE.
    ///
    /// # Errors
    /// Retains the exact stage path and creation acknowledgement on failure.
    pub(crate) async fn stage_sftp_link(
        &self,
        destination: &[u8],
        stage: &[u8],
        target: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpStage<'_>, SftpStageFailure> {
        let path = SftpString::from(stage);
        let target = SftpString::from(target);
        self.validate_mutation_path(destination)
            .and_then(|()| self.validate_mutation_path(stage))
            .and_then(|()| validate_operands(destination, stage, target.as_bytes()))
            .map_err(|error| SftpStageFailure {
                stage_removed: false,
                receipt: Default::default(),
                path: path.clone(),
                writer: SftpWriterState::Absent,
                acknowledged_bytes: 0,
                error,
            })?;

        let (result, progress) = self
            .sftp_mutation((cancelled, None), async |sftp, version, _, pending| {
                let order = self
                    .symlink_order(&version.extensions)
                    .map_err(SftpMutation::Failed)?;
                stage_link(sftp, destination, &path, &target, order, pending).await
            })
            .await;
        let (attributes, guards) = result.map_err(|error| SftpStageFailure {
            stage_removed: progress.stage_removed,
            receipt: progress.receipt,
            path: path.clone(),
            writer: progress.state,
            acknowledged_bytes: 0,
            error,
        })?;

        Ok(SftpStage {
            session: self,
            path,
            attributes,
            verification: SftpVerification::default(),
            guards: Some(guards),
            link_target: Some(target),
        })
    }
}

async fn stage_link(
    sftp: &RawSftpSession,
    destination: &[u8],
    path: &SftpString,
    target: &SftpString,
    order: SymlinkOrder,
    pending: &mut Pending<'_>,
) -> Result<(FileAttributes, guards::Destination), SftpMutation> {
    let guards = guards::Destination::capture(sftp, destination).await?;
    guards.validate_parent(sftp).await?;
    guards::require_absent(sftp, path).await?;
    create_link(sftp, order, path, target, pending).await?;
    let attributes = pending.observed(
        SftpRequest::StageInspection,
        stage_attributes(sftp, path).await,
    )?;
    pending.observed(
        SftpRequest::StageInspection,
        verify_target(sftp, path, &attributes, target).await,
    )?;
    guards.validate_parent(sftp).await?;
    Ok((attributes, guards))
}

fn validate_operands(destination: &[u8], stage: &[u8], target: &[u8]) -> Result<(), SftpMutation> {
    if parent(destination)? != parent(stage)? || destination == stage {
        return Err(invalid(
            "SFTP link stage and destination must be distinct siblings",
        ));
    }
    if target.is_empty() || target.contains(&0) {
        return Err(invalid("SFTP link target is empty or contains NUL"));
    }
    Ok(())
}

async fn create_link(
    sftp: &RawSftpSession,
    order: SymlinkOrder,
    path: &SftpString,
    target: &SftpString,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    let (first, second) = match order {
        SymlinkOrder::LinkFirst => (path, target),
        SymlinkOrder::TargetFirst => (target, path),
    };
    pending.progress.state = SftpWriterState::CreateUnconfirmed;
    let result = pending
        .request(
            SftpRequest::Symlink,
            sftp.symlink(first.clone(), second.clone()),
        )
        .await;
    match &result {
        Ok(_) => pending.progress.state = SftpWriterState::LinkCreated,
        Err(SftpMutation::Failed(_)) => pending.progress.state = SftpWriterState::Absent,
        Err(SftpMutation::OutcomeUnknown { .. }) => {}
    }
    result.map(|_| ())
}

pub(super) async fn verify_target(
    sftp: &RawSftpSession,
    path: &SftpString,
    attrs: &FileAttributes,
    expected: &SftpString,
) -> Result<(), SftpMutation> {
    if attrs.file_type() != FileType::Symlink {
        return Err(invalid("SFTP staging entry is not a symbolic link"));
    }
    let name = timeout(CONNECT_TIMEOUT, sftp.readlink(path.clone()))
        .await
        .map_err(|_| SftpMutation::Failed(timed_out("SFTP READLINK")))?
        .map_err(|error| SftpMutation::Failed(sftp_error("SFTP READLINK", error)))?;
    if !matches!(name.files.as_slice(), [entry] if &entry.filename == expected) {
        return Err(invalid("SFTP link target did not match the approved bytes"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
