use super::{SftpCommit, SftpMutation, invalid, parent, same_stage, stage_attributes};
use russh_sftp::{
    client::RawSftpSession,
    protocol::{FileAttributes, FileType, SftpString},
};
use std::io;

pub(super) struct Destination {
    path: SftpString,
    previous: Option<FileAttributes>,
    parents: Parents,
}

impl Destination {
    pub(super) async fn capture(sftp: &RawSftpSession, path: &[u8]) -> Result<Self, SftpMutation> {
        let parents = Parents::capture(sftp, path).await?;
        let path = SftpString::from(path);
        let previous = existing(sftp, &path).await?;
        Ok(Self {
            path,
            previous,
            parents,
        })
    }

    pub(super) fn approves(&self, path: &[u8]) -> bool {
        self.path.as_bytes() == path
    }

    pub(super) fn require_previous(
        &self,
        expected: Option<&FileAttributes>,
    ) -> Result<(), SftpMutation> {
        match (expected, self.previous.as_ref()) {
            (None, None) => Ok(()),
            (Some(expected), Some(previous)) if same_stage(expected, previous) => Ok(()),
            _ => Err(invalid("SFTP destination changed since approval")),
        }
    }

    pub(super) async fn validate_parent(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        self.parents.validate(sftp).await
    }
}

pub(super) fn validate_destination(
    guards: Option<&Destination>,
    mode: SftpCommit,
    current: Option<&FileAttributes>,
) -> Result<(), SftpMutation> {
    let previous = guards.and_then(|guards| guards.previous.as_ref());
    match (mode, previous, current) {
        (SftpCommit::Publish, _, Some(_)) => Err(SftpMutation::Failed(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "SFTP publication destination already exists",
        ))),
        (SftpCommit::Publish, None, None) => Ok(()),
        (SftpCommit::Replace, Some(previous), Some(actual))
            if matches!(previous.file_type(), FileType::File | FileType::Symlink)
                && same_stage(previous, actual) =>
        {
            Ok(())
        }
        _ => Err(invalid("SFTP destination changed since approval")),
    }
}

pub(super) async fn existing(
    sftp: &RawSftpSession,
    path: &SftpString,
) -> Result<Option<FileAttributes>, SftpMutation> {
    match stage_attributes(sftp, path).await {
        Ok(attrs) => Ok(Some(attrs)),
        Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) struct Parents(Vec<(SftpString, FileAttributes)>);

impl Parents {
    pub(super) async fn capture(sftp: &RawSftpSession, path: &[u8]) -> Result<Self, SftpMutation> {
        let parent = parent(path)?;
        let mut parents = Vec::new();
        for end in parent
            .iter()
            .enumerate()
            .filter_map(|(i, &byte)| (byte == b'/').then_some(i.max(1)))
        {
            let prefix = SftpString::from(&parent[..end]);
            let attrs = stage_attributes(sftp, &prefix).await?;
            if attrs.file_type() != FileType::Dir {
                return Err(invalid("SFTP stage ancestor is not a verified directory"));
            }
            parents.push((prefix, attrs));
        }
        Ok(Self(parents))
    }

    pub(super) async fn validate(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        for (path, before) in &self.0 {
            let after = stage_attributes(sftp, path).await?;
            if after.file_type() != FileType::Dir
                || before.permissions != after.permissions
                || before.uid != after.uid
                || before.gid != after.gid
            {
                return Err(invalid("SFTP stage ancestor changed"));
            }
        }
        Ok(())
    }
}
