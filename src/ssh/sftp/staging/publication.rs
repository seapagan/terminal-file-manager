use super::*;

/// An acknowledged publication and any private name the server retained.
pub struct SftpPublication<'a> {
    pub destination: SftpString,
    pub remaining_stage: Option<SftpStage<'a>>,
}

/// Exact publication operands survive rejected and unacknowledged requests.
#[derive(Debug)]
pub struct SftpPublicationFailure {
    pub receipt: SftpReceipt,
    pub stage: SftpString,
    pub destination: SftpString,
    pub verified_bytes: u64,
    pub error: SftpMutation,
}

impl<'a> SftpStage<'a> {
    /// Exact raw stage path.
    pub fn path(&self) -> &[u8] {
        self.path.as_bytes()
    }

    /// Acknowledged and independently verified properties of this stage.
    pub fn verification(&self) -> SftpVerification {
        self.verification
    }

    /// No-follow attributes captured during stage verification.
    pub(crate) fn attributes(&self) -> &FileAttributes {
        &self.attributes
    }

    /// Bind captured destination evidence to the caller's approved snapshot.
    pub(crate) fn require_destination(
        &self,
        expected: Option<&FileAttributes>,
    ) -> Result<(), SftpMutation> {
        self.guards
            .as_ref()
            .ok_or_else(|| invalid("No guarded SFTP destination evidence"))?
            .require_previous(expected)
    }

    /// Publish a validated stage beside its staging path.
    ///
    /// # Errors
    /// Reports validation errors, unsupported operations, and uncertain replies.
    /// An unsupported extension may fall back to a checked standard rename.
    pub async fn commit(
        self,
        destination: &[u8],
        mode: SftpCommit,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.publish(destination, mode, cancelled)
            .await
            .map(|_| ())
            .map_err(|failure| failure.error)
    }

    /// Publish and retain a typed acknowledgement or exact failure operands.
    ///
    /// # Errors
    /// Reports validation errors, unsupported operations, and uncertain replies.
    pub async fn publish(
        self,
        destination: &[u8],
        mode: SftpCommit,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpPublication<'a>, SftpPublicationFailure> {
        self.publish_with_stage(destination, mode, cancelled)
            .await
            .map_err(|failure| failure.0)
    }

    pub(crate) async fn publish_with_stage(
        self,
        destination: &[u8],
        mode: SftpCommit,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<SftpPublication<'a>, Box<(SftpPublicationFailure, Option<Self>)>> {
        let path = SftpString::from(destination);
        let preflight = self
            .session
            .validate_mutation_path(destination)
            .and_then(|()| self.approves(destination, mode));
        #[cfg(test)]
        let preflight =
            preflight.and_then(|()| crate::ssh::test_sftp::publication_admission(self.session));
        let (result, progress) = match preflight {
            Ok(()) => {
                self.session
                    .sftp_mutation((cancelled, None), async |sftp, version, _, pending| {
                        self.publish_stage(sftp, version, &path, mode, pending)
                            .await
                    })
                    .await
            }
            Err(error) => (Err(error), WriterProgress::default()),
        };
        let stage_remains = match result {
            Ok(stage_remains) => stage_remains,
            Err(error) => {
                let known = matches!(error, SftpMutation::Failed(_));
                let failure = SftpPublicationFailure {
                    receipt: publication_receipt(progress.receipt, mode),
                    stage: self.path.clone(),
                    destination: path,
                    verified_bytes: if self.link_target.is_some() {
                        0
                    } else {
                        self.attributes.size.unwrap_or_default()
                    },
                    error,
                };
                return Err(Box::new((failure, known.then_some(self))));
            }
        };
        Ok(SftpPublication {
            destination: path,
            remaining_stage: stage_remains.then_some(self),
        })
    }

    /// Remove a still-verified private stage on its original authenticated session.
    ///
    /// # Errors
    /// Refuses unguarded staging names, changed evidence, or uncertain removal.
    pub async fn discard(
        self,
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        let guards = self
            .guards
            .as_ref()
            .ok_or_else(|| invalid("No guarded SFTP stage to discard"))?;
        // Cleanup may be the last step of an already cancelled operation.
        let opened = self
            .session
            .acquire_sftp_bounded(Work::Bulk, &mut cancelled)
            .await
            .map_err(SftpMutation::Failed)?;
        self.session
            .sftp_mutation_on(opened, (cancelled, None), async |sftp, _, _, pending| {
                guards.validate_parent(sftp).await?;
                self.validate_stage(sftp).await?;
                pending
                    .request(SftpRequest::StageRemove, sftp.remove(self.path.clone()))
                    .await?;
                Ok(())
            })
            .await
            .0
    }

    fn approves(&self, destination: &[u8], mode: SftpCommit) -> Result<(), SftpMutation> {
        if matches!(mode, SftpCommit::Replace) && self.guards.is_none() {
            return Err(invalid(
                "SFTP replacement requires guarded destination evidence",
            ));
        }
        if parent(self.path.as_bytes())? != parent(destination)?
            || self.path.as_bytes() == destination
            || self
                .guards
                .as_ref()
                .is_some_and(|guards| !guards.approves(destination))
        {
            return Err(invalid(
                "SFTP stage and destination must be distinct siblings",
            ));
        }
        Ok(())
    }

    async fn publish_stage(
        &self,
        sftp: &RawSftpSession,
        version: &Version,
        destination: &SftpString,
        mode: SftpCommit,
        pending: &mut Pending<'_>,
    ) -> Result<bool, SftpMutation> {
        let extension = match mode {
            // Some hardlink implementations follow the source symlink.
            SftpCommit::Publish if self.link_target.is_some() => None,
            SftpCommit::Publish => Some(extensions::HARDLINK),
            SftpCommit::Replace => Some(extensions::POSIX_RENAME),
        };
        if extension.is_some_and(|extension| advertised(version, extension)) {
            self.validate_publication(sftp, destination, mode).await?;
            match self
                .publish_extended(sftp, destination, mode, pending)
                .await
            {
                Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Unsupported => {}
                result => return result,
            }
        }
        self.validate_publication(sftp, destination, mode).await?;
        pending
            .request(
                SftpRequest::Rename,
                sftp.rename(self.path.clone(), destination.clone()),
            )
            .await?;
        Ok(false)
    }

    async fn publish_extended(
        &self,
        sftp: &RawSftpSession,
        destination: &SftpString,
        mode: SftpCommit,
        pending: &mut Pending<'_>,
    ) -> Result<bool, SftpMutation> {
        let source = self.path.clone();
        let destination = destination.clone();
        match mode {
            SftpCommit::Publish => {
                pending
                    .request(SftpRequest::Publish, sftp.hardlink(source, destination))
                    .await?;
                Ok(true)
            }
            SftpCommit::Replace => {
                pending
                    .request(SftpRequest::Replace, sftp.posix_rename(source, destination))
                    .await?;
                Ok(false)
            }
        }
    }

    async fn validate_publication(
        &self,
        sftp: &RawSftpSession,
        destination: &SftpString,
        mode: SftpCommit,
    ) -> Result<(), SftpMutation> {
        if let Some(guards) = &self.guards {
            guards.validate_parent(sftp).await?;
        }
        self.validate_stage(sftp).await?;
        // Keep the destination check last, immediately before the mutation.
        let current = guards::existing(sftp, destination).await?;
        guards::validate_destination(self.guards.as_ref(), mode, current.as_ref())
    }

    async fn validate_stage(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        let attrs = stage_attributes(sftp, &self.path).await?;
        if !same_stage(&self.attributes, &attrs) {
            return Err(invalid(
                "SFTP staging entry changed before publication or cleanup",
            ));
        }
        if let Some(target) = &self.link_target {
            link::verify_target(sftp, &self.path, &attrs, target).await?;
        }
        Ok(())
    }
}

fn publication_receipt(mut receipt: SftpReceipt, mode: SftpCommit) -> SftpReceipt {
    if receipt.issues.is_empty() {
        let purpose = match mode {
            SftpCommit::Publish => SftpRequest::Publish,
            SftpCommit::Replace => SftpRequest::Replace,
        };
        receipt
            .issues
            .push((purpose, SftpRequestIssue::NotSubmitted));
    }
    receipt
}
