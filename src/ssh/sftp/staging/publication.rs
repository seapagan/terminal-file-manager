use super::*;

/// An acknowledged publication and any private name the server retained.
pub struct SftpPublication<'a> {
    pub destination: SftpString,
    pub remaining_stage: Option<SftpStage<'a>>,
}

/// Exact publication operands survive rejected and unacknowledged requests.
#[derive(Debug)]
pub struct SftpPublicationFailure {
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

    /// Publish a validated stage beside its staging path.
    ///
    /// # Errors
    /// Reports validation errors, unsupported operations, and uncertain replies.
    /// No fallback write or rename is attempted.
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
        let path = SftpString::from(destination);
        let result = match self.approves(destination, mode) {
            Ok(()) => {
                self.session
                    .sftp_mutation(cancelled, async |sftp, version, _, pending| {
                        require_extension(version, mode)?;
                        if let Some(guards) = &self.guards {
                            guards.validate_before_commit(sftp, mode).await?;
                        }
                        self.validate_stage(sftp).await?;
                        publish(sftp, &self.path, &path, mode, pending).await
                    })
                    .await
                    .0
            }
            Err(error) => Err(error),
        };
        result.map_err(|error| SftpPublicationFailure {
            stage: self.path.clone(),
            destination: path.clone(),
            verified_bytes: self.attributes.size.unwrap_or_default(),
            error,
        })?;
        Ok(SftpPublication {
            destination: path,
            remaining_stage: matches!(mode, SftpCommit::Publish).then_some(self),
        })
    }

    /// Remove a still-verified private stage on its original authenticated session.
    ///
    /// # Errors
    /// Refuses unguarded staging names, changed evidence, or uncertain removal.
    pub async fn discard(
        self,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        let guards = self
            .guards
            .as_ref()
            .ok_or_else(|| invalid("No guarded SFTP stage to discard"))?;
        self.session
            .sftp_mutation(cancelled, async |sftp, _, _, pending| {
                guards.validate_parent(sftp).await?;
                self.validate_stage(sftp).await?;
                pending
                    .request("SFTP remove owned stage", sftp.remove(self.path.clone()))
                    .await?;
                Ok(())
            })
            .await
            .0
    }

    fn approves(&self, destination: &[u8], mode: SftpCommit) -> Result<(), SftpMutation> {
        if matches!(mode, SftpCommit::RenameNew) && self.session.identified_sftpgo {
            return Err(SftpMutation::Failed(io::Error::new(
                io::ErrorKind::Unsupported,
                "SFTPGo standard rename can overwrite the destination",
            )));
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

    async fn validate_stage(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        let attrs = stage_attributes(sftp, &self.path).await?;
        if !same_stage(&self.attributes, &attrs) {
            return Err(invalid(
                "SFTP staging file changed before publication or cleanup",
            ));
        }
        Ok(())
    }
}

async fn publish(
    sftp: &RawSftpSession,
    source: &SftpString,
    destination: &SftpString,
    mode: SftpCommit,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    let status = match mode {
        SftpCommit::RenameNew => {
            pending
                .request(
                    "SFTP rename to new name",
                    sftp.rename(source.clone(), destination.clone()),
                )
                .await
        }
        SftpCommit::Publish => {
            pending
                .request(
                    "SFTP publish",
                    sftp.hardlink(source.clone(), destination.clone()),
                )
                .await
        }
        SftpCommit::Replace => {
            pending
                .request(
                    "SFTP replace",
                    sftp.posix_rename(source.clone(), destination.clone()),
                )
                .await
        }
    };
    status.map(|_| ())
}

fn require_extension(version: &Version, mode: SftpCommit) -> Result<(), SftpMutation> {
    let extension = match mode {
        SftpCommit::RenameNew => return Ok(()),
        SftpCommit::Publish => extensions::HARDLINK,
        SftpCommit::Replace => extensions::POSIX_RENAME,
    };
    if advertised(version, extension) {
        Ok(())
    } else {
        Err(SftpMutation::Failed(io::Error::new(
            io::ErrorKind::Unsupported,
            extension,
        )))
    }
}
