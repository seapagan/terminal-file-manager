//! Guarded namespace requests for transfer operations.
use super::*;

impl Session {
    /// Create a new directory at an exact path under verified parents.
    pub(crate) async fn mkdir_sftp_operation(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.sftp_mutation(cancelled, async |sftp, _, _, pending| {
            let parents = guards::Parents::capture(sftp, path).await?;
            let path = SftpString::from(path);
            parents.validate(sftp).await?;
            require_absent(sftp, &path).await?;
            pending
                .request("SFTP MKDIR", sftp.mkdir(path, FileAttributes::default()))
                .await?;
            Ok(())
        })
        .await
        .0
    }

    /// Remove a revalidated source after confirmed destination publication.
    ///
    /// Callers must revalidate directories before traversing them and account for
    /// every child before requesting removal. RMDIR checks emptiness on the server.
    pub(crate) async fn remove_sftp_operation(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.sftp_mutation(cancelled, async |sftp, _, _, pending| {
            let parents = guards::Parents::capture(sftp, path).await?;
            let path = SftpString::from(path);
            parents.validate(sftp).await?;
            let actual = stage_attributes(sftp, &path).await?;
            if !matches_removal(expected, &actual, directory) {
                return Err(invalid("SFTP source changed before removal"));
            }
            if directory {
                pending.request("SFTP RMDIR", sftp.rmdir(path)).await?;
            } else {
                pending.request("SFTP REMOVE", sftp.remove(path)).await?;
            }
            Ok(())
        })
        .await
        .0
    }
}

fn matches_removal(expected: &FileAttributes, actual: &FileAttributes, directory: bool) -> bool {
    if directory {
        // Removing children can change both size and mtime.
        expected.file_type() == FileType::Dir
            && actual.file_type() == FileType::Dir
            && expected.permissions == actual.permissions
            && expected.uid == actual.uid
            && expected.gid == actual.gid
    } else {
        matches!(expected.file_type(), FileType::File | FileType::Symlink)
            && same_stage(expected, actual)
    }
}

async fn require_absent(sftp: &RawSftpSession, path: &SftpString) -> Result<(), SftpMutation> {
    if guards::existing(sftp, path).await?.is_some() {
        return Err(SftpMutation::Failed(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "SFTP creation path already exists",
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_removal_allows_child_updates_but_rejects_changed_owner_or_type() {
        let expected = FileAttributes {
            permissions: Some(0o40755),
            uid: Some(1000),
            gid: Some(1000),
            size: Some(4096),
            mtime: Some(1),
            ..FileAttributes::default()
        };
        let mut actual = expected.clone();
        actual.size = Some(512);
        actual.mtime = Some(2);
        assert!(matches_removal(&expected, &actual, true));
        actual.uid = Some(1001);
        assert!(!matches_removal(&expected, &actual, true));
        actual.uid = expected.uid;
        actual.permissions = Some(0o120755);
        assert!(!matches_removal(&expected, &actual, true));
        assert!(!matches_removal(&expected, &actual, false));
    }
}
