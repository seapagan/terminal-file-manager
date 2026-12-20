//! Permission updates using the strongest available SFTP operation.
use super::*;
use russh_sftp::{protocol::Packet, ser};
use serde::Serialize;

const LSETSTAT: &str = "lsetstat@openssh.com";
const VERIFY: &str = "SFTP chmod verification";

impl Session {
    /// Change the mode of an approved entry and confirm it with fresh no-follow evidence.
    pub(crate) async fn chmod_sftp_operation(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        mode: u32,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.validate_mutation_path(path)?;
        let mut change = PermissionChange::new(path, expected, link_target, mode)?;
        change.win32 = self.is_win32_openssh();
        self.sftp_mutation(cancelled, async |sftp, version, _, pending| {
            change
                .apply(sftp, advertised(version, LSETSTAT), pending)
                .await
        })
        .await
        .0
    }
}

#[derive(Serialize)]
struct NoFollow<'a> {
    path: &'a SftpString,
    attrs: &'a FileAttributes,
}

struct PermissionChange<'a> {
    path: SftpString,
    expected: &'a FileAttributes,
    link_target: Option<&'a SftpString>,
    mode: u32,
    win32: bool,
}

impl<'a> PermissionChange<'a> {
    fn new(
        path: &[u8],
        expected: &'a FileAttributes,
        link_target: Option<&'a SftpString>,
        mode: u32,
    ) -> Result<Self, SftpMutation> {
        parent(path)?;
        if mode > 0o7777 || expected.permissions.is_none() {
            return Err(invalid(
                "SFTP chmod requires a valid mode and observed permissions",
            ));
        }
        match (expected.file_type(), link_target) {
            (FileType::File | FileType::Dir, None) | (FileType::Symlink, Some(_)) => {}
            _ => {
                return Err(invalid(
                    "SFTP chmod requires a regular file, directory or verified link",
                ));
            }
        }
        Ok(Self {
            path: path.into(),
            expected,
            link_target,
            mode,
            win32: false,
        })
    }

    fn attributes(&self) -> FileAttributes {
        FileAttributes {
            permissions: Some(self.mode),
            ..Default::default()
        }
    }

    async fn validate(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
    ) -> Result<(), SftpMutation> {
        parents.validate(sftp).await?;
        let actual = stage_attributes(sftp, &self.path).await?;
        if !same_stage(self.expected, &actual) {
            return Err(invalid("SFTP chmod target changed since approval"));
        }
        if let Some(target) = self.link_target {
            link::verify_target(sftp, &self.path, &actual, target).await?;
        }
        Ok(())
    }

    async fn apply(
        &self,
        sftp: &RawSftpSession,
        no_follow: bool,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        pending.check_stopping()?;
        if self.link_target.is_some() && !no_follow {
            return Err(unsupported_link());
        }
        let parents = guards::Parents::capture(sftp, self.path.as_bytes()).await?;
        self.update(sftp, &parents, no_follow, pending).await?;
        pending.operation = Some(VERIFY);
        self.verify_applied(sftp, &parents).await?;
        pending.operation = None;
        Ok(())
    }

    async fn update(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
        no_follow: bool,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        if self.expected.file_type() == FileType::File {
            match self.on_handle(sftp, parents, pending).await {
                Err(error) if is_unsupported(&error) => {}
                outcome => return outcome,
            }
        }
        self.on_path(sftp, parents, no_follow, pending).await
    }

    async fn on_path(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
        no_follow: bool,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        if no_follow {
            self.validate(sftp, parents).await?;
            match self.no_follow(sftp, pending).await {
                Err(error) if is_unsupported(&error) => {
                    if self.link_target.is_some() {
                        return Err(unsupported_link());
                    }
                }
                outcome => return outcome,
            }
        }
        // SFTP v3 cannot bind SETSTAT to the object observed by LSTAT.
        self.validate(sftp, parents).await?;
        pending
            .request(
                "SFTP SETSTAT",
                sftp.setstat(self.path.clone(), self.attributes()),
            )
            .await
            .map(|_| ())
    }

    async fn no_follow(
        &self,
        sftp: &RawSftpSession,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        let attrs = self.attributes();
        let payload = ser::to_bytes(&NoFollow {
            path: &self.path,
            attrs: &attrs,
        })
        .map_err(|error| SftpMutation::Failed(io::Error::other(error)))?;
        pending
            .request("SFTP LSETSTAT", async {
                match sftp.extended(LSETSTAT, payload.to_vec()).await? {
                    Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
                    Packet::Status(status) => Err(status.into()),
                    _ => Err(Error::UnexpectedPacket),
                }
            })
            .await
    }

    async fn on_handle(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        self.validate(sftp, parents).await?;
        pending.check_stopping()?;
        let handle = self.open_handle(sftp).await?;
        let outcome = async {
            let actual = sftp
                .fstat(handle.clone())
                .await
                .map_err(|error| SftpMutation::Failed(sftp_error("SFTP chmod FSTAT", error)))?;
            if !same_read_handle(self.expected, &actual.attrs, self.win32) {
                return Err(invalid(
                    "SFTP chmod handle differs from the approved target",
                ));
            }
            self.validate(sftp, parents).await?;
            pending
                .request(
                    "SFTP FSETSTAT",
                    sftp.fsetstat(handle.clone(), self.attributes()),
                )
                .await
                .map(|_| ())
        }
        .await;
        if outcome.is_ok() {
            // A transport interruption during CLOSE still leaves an applied but unverified chmod.
            pending.operation = Some(VERIFY);
        }
        // Closing a read-only handle cannot undo a permission acknowledgement.
        let _ = timeout(DISCONNECT_TIMEOUT, sftp.close(handle)).await;
        outcome
    }

    async fn open_handle(&self, sftp: &RawSftpSession) -> Result<SftpHandle, SftpMutation> {
        match sftp
            .open(
                self.path.clone(),
                OpenFlags::READ,
                FileAttributes::default(),
            )
            .await
        {
            Ok(open) => Ok(open.handle),
            // OPEN was read-only and no permission request has been sent.
            Err(Error::Status(status))
                if matches!(
                    status.status_code,
                    StatusCode::PermissionDenied | StatusCode::OpUnsupported
                ) =>
            {
                Err(unsupported())
            }
            Err(error) => Err(SftpMutation::Failed(sftp_error("SFTP chmod open", error))),
        }
    }

    async fn verify_applied(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
    ) -> Result<(), SftpMutation> {
        let verification = async {
            parents.validate(sftp).await?;
            let actual = stage_attributes(sftp, &self.path).await?;
            let mut updated = self.expected.clone();
            updated.permissions = updated.permissions.map(|mode| mode & !0o7777 | self.mode);
            if !same_stage(&updated, &actual) {
                return Err(invalid(
                    "Updated mode or target evidence differs from approval",
                ));
            }
            if let Some(target) = self.link_target {
                link::verify_target(sftp, &self.path, &actual, target).await?;
            }
            Ok(())
        }
        .await;
        verification.map_err(|error: SftpMutation| SftpMutation::OutcomeUnknown {
            operation: VERIFY,
            error: io::Error::other(format!(
                "Permission update acknowledged, but verification failed: {error:?}"
            )),
        })
    }
}

fn unsupported() -> SftpMutation {
    SftpMutation::Failed(io::Error::new(
        io::ErrorKind::Unsupported,
        "No supported SFTP permission update",
    ))
}

fn unsupported_link() -> SftpMutation {
    SftpMutation::Failed(io::Error::new(
        io::ErrorKind::Unsupported,
        "This SFTP server lacks no-follow permission updates for symbolic links",
    ))
}

fn is_unsupported(error: &SftpMutation) -> bool {
    matches!(error, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::Unsupported)
}

#[cfg(test)]
#[path = "permissions/tests.rs"]
mod tests;
