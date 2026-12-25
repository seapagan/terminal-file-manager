use super::*;

impl Session {
    /// Rename exact paths on this session after rechecking the approved operands.
    ///
    /// Symlinks require their approved raw READLINK value. A directory may move
    /// to an absent name. Replacement requires an approved file or link.
    ///
    /// Success means the server acknowledged the request. The caller must
    /// verify the destination and source absence before recording a completed move.
    pub(crate) async fn rename_sftp_operation(
        &self,
        source: &[u8],
        expected: &FileAttributes,
        expected_link_target: Option<&[u8]>,
        destination: &[u8],
        previous: Option<&FileAttributes>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.validate_mutation_path(source)?;
        self.validate_mutation_path(destination)?;
        let rename = Rename::new(
            source,
            expected,
            expected_link_target,
            destination,
            previous,
        )?;
        self.sftp_mutation((cancelled, None), async |sftp, version, _, pending| {
            rename.execute(sftp, version, pending).await
        })
        .await
        .0
    }

    /// Change the spelling of a confirmed same-directory entry.
    pub(crate) async fn rename_sftp_case(
        &self,
        source: &[u8],
        expected: &FileAttributes,
        link_target: Option<&[u8]>,
        destination: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        if self.is_win32_openssh() {
            return Err(SftpMutation::Failed(io::Error::new(
                io::ErrorKind::Unsupported,
                "Win32 OpenSSH cannot safely rename an entry to a case alias",
            )));
        }
        self.validate_mutation_path(source)?;
        self.validate_mutation_path(destination)?;
        let mut rename = Rename::new(source, expected, link_target, destination, None)?;
        if !rename.shared_parent {
            return Err(invalid(
                "SFTP case rename requires an unchanged parent directory",
            ));
        }
        rename.previous = Some(expected);
        self.sftp_mutation((cancelled, None), async |sftp, version, _, pending| {
            if !advertised(version, extensions::POSIX_RENAME) {
                return Err(SftpMutation::Failed(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "SFTP case rename requires POSIX rename",
                )));
            }
            let (parents, _) = rename.capture_parents(sftp).await?;
            rename.validate(sftp, (&parents, None)).await?;
            rename.posix_rename(sftp, pending).await
        })
        .await
        .0
    }
}

pub(super) struct Rename<'a> {
    source: SftpString,
    expected: &'a FileAttributes,
    expected_link_target: Option<SftpString>,
    destination: SftpString,
    previous: Option<&'a FileAttributes>,
    shared_parent: bool,
}

impl<'a> Rename<'a> {
    pub(super) fn new(
        source: &[u8],
        expected: &'a FileAttributes,
        expected_link_target: Option<&[u8]>,
        destination: &[u8],
        previous: Option<&'a FileAttributes>,
    ) -> Result<Self, SftpMutation> {
        let shared_parent = validate_paths(source, destination)?;
        let kind = expected.file_type();
        validate_source_kind(kind, expected_link_target)?;
        if previous.is_some_and(|previous| {
            kind == FileType::Dir
                || !matches!(previous.file_type(), FileType::File | FileType::Symlink)
        }) {
            return Err(invalid(
                "SFTP rename cannot replace a directory or special entry",
            ));
        }
        Ok(Self {
            source: source.into(),
            expected,
            expected_link_target: expected_link_target.map(SftpString::from),
            destination: destination.into(),
            previous,
            shared_parent,
        })
    }

    async fn execute(
        &self,
        sftp: &RawSftpSession,
        version: &Version,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        pending.check_stopping()?;
        let (source_parents, destination_parents) = self.capture_parents(sftp).await?;
        let parents = (&source_parents, destination_parents.as_ref());
        self.validate(sftp, parents).await?;
        if self.previous.is_some() && advertised(version, extensions::POSIX_RENAME) {
            match self.posix_rename(sftp, pending).await {
                Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Unsupported => {
                    pending.check_stopping()?;
                    self.validate(sftp, parents).await?;
                }
                result => return result,
            }
        }
        self.standard_rename(sftp, pending).await
    }

    pub(super) async fn capture_parents(
        &self,
        sftp: &RawSftpSession,
    ) -> Result<(guards::Parents, Option<guards::Parents>), SftpMutation> {
        let source = guards::Parents::capture(sftp, self.source.as_bytes()).await?;
        let destination = if self.shared_parent {
            None
        } else {
            Some(guards::Parents::capture(sftp, self.destination.as_bytes()).await?)
        };
        Ok((source, destination))
    }

    pub(super) async fn validate(
        &self,
        sftp: &RawSftpSession,
        (source_parents, destination_parents): (&guards::Parents, Option<&guards::Parents>),
    ) -> Result<(), SftpMutation> {
        source_parents.validate(sftp).await?;
        if let Some(parents) = destination_parents {
            parents.validate(sftp).await?;
        }
        self.validate_source(sftp).await?;
        self.validate_destination(sftp).await
    }

    pub(super) async fn validate_source(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        let Some(actual) = guards::existing(sftp, &self.source).await? else {
            return Err(invalid("Approved SFTP rename source is no longer present"));
        };
        if !same_stage(self.expected, &actual) {
            return Err(invalid("SFTP rename source changed since approval"));
        }
        if let Some(target) = &self.expected_link_target {
            link::verify_target(sftp, &self.source, &actual, target).await?;
        }
        Ok(())
    }

    async fn validate_destination(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        // The exact destination LSTAT is the last wire observation before either mutation.
        if let Some(previous) = self.previous {
            let current = guards::existing(sftp, &self.destination).await?;
            if !current.is_some_and(|actual| same_stage(previous, &actual)) {
                return Err(invalid("SFTP rename destination changed since approval"));
            }
            Ok(())
        } else {
            guards::require_absent(sftp, &self.destination).await
        }
    }

    async fn posix_rename(
        &self,
        sftp: &RawSftpSession,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        pending
            .request(
                SftpRequest::PosixRename,
                sftp.posix_rename(self.source.clone(), self.destination.clone()),
            )
            .await?;
        Ok(())
    }

    pub(super) async fn standard_rename(
        &self,
        sftp: &RawSftpSession,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        let result = pending
            .request(
                SftpRequest::Rename,
                sftp.rename(self.source.clone(), self.destination.clone()),
            )
            .await;
        // SFTP v3 uses generic Failure for late collisions and other refusals.
        if self.previous.is_none()
            && matches!(&result, Err(SftpMutation::Failed(error))
                if error.kind() == io::ErrorKind::Other)
            && guards::existing(sftp, &self.destination)
                .await
                .is_ok_and(|item| item.is_some())
        {
            return Err(SftpMutation::Failed(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "SFTP rename was refused and the destination is now occupied",
            )));
        }
        result.map(|_| ())
    }
}

pub(super) fn validate_paths(source: &[u8], destination: &[u8]) -> Result<bool, SftpMutation> {
    let source_parent = parent(source)?;
    let destination_parent = parent(destination)?;
    if source == destination || beneath(source, destination) || beneath(destination, source) {
        return Err(invalid("SFTP rename operands overlap"));
    }
    Ok(source_parent == destination_parent)
}

fn validate_source_kind(kind: FileType, target: Option<&[u8]>) -> Result<(), SftpMutation> {
    match (kind, target) {
        (FileType::File | FileType::Dir, None) => Ok(()),
        (FileType::Symlink, Some(target)) if !target.is_empty() && !target.contains(&0) => Ok(()),
        _ => Err(invalid(
            "SFTP rename source type or link evidence is invalid",
        )),
    }
}

fn beneath(parent: &[u8], path: &[u8]) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.starts_with(b"/"))
}

#[cfg(test)]
#[path = "rename/tests.rs"]
mod tests;
