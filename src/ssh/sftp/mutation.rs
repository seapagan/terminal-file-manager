//! Guarded namespace requests for transfer operations.
use super::*;
use crate::fs::remote::same_named_permissions;

#[path = "mutation/permissions.rs"]
mod permissions;
#[path = "mutation/rename.rs"]
mod rename;
#[path = "mutation/trash.rs"]
mod trash;
pub(crate) use trash::{SftpTrashFailure, SftpTrashPhase, SftpTrashRequest};

#[derive(Debug)]
pub(crate) enum MkdirFailure {
    /// MKDIR returned a generic failure STATUS, with no unresolved mutation.
    Rejected(io::Error),
    Mutation(SftpMutation),
}

impl Session {
    /// Create a new directory at an exact path under verified parents.
    pub(crate) async fn mkdir_sftp_operation(
        &self,
        path: &[u8],
        permissions: Option<u32>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.mkdir_sftp(path, permissions, cancelled)
            .await
            .map_err(|failure| match failure {
                MkdirFailure::Rejected(error) => SftpMutation::Failed(error),
                MkdirFailure::Mutation(error) => error,
            })
    }

    pub(crate) async fn mkdir_sftp_transfer(
        &self,
        path: &[u8],
        permissions: u32,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), MkdirFailure> {
        self.mkdir_sftp(path, Some(permissions), cancelled).await
    }

    async fn mkdir_sftp(
        &self,
        path: &[u8],
        permissions: Option<u32>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), MkdirFailure> {
        self.validate_mutation_path(path)
            .map_err(MkdirFailure::Mutation)?;
        let attrs = FileAttributes {
            permissions,
            ..FileAttributes::default()
        };
        let mut rejected = false;
        self.sftp_mutation((cancelled, None), async |sftp, _, _, pending| {
            create_directory(sftp, path, attrs, pending, &mut rejected).await
        })
        .await
        .0
        .map_err(|failure| match failure {
            SftpMutation::Failed(error) if rejected => MkdirFailure::Rejected(error),
            error => MkdirFailure::Mutation(error),
        })
    }

    /// Unlink a revalidated entry or remove an approved empty directory.
    ///
    /// Callers must revalidate directories before traversing them and account for
    /// every child before requesting removal. RMDIR checks emptiness on the server.
    pub(crate) async fn remove_sftp_operation(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpMutation> {
        self.validate_mutation_path(path)?;
        self.sftp_mutation((cancelled, None), async |sftp, _, _, pending| {
            remove_source(sftp, path, expected, link_target, directory, pending).await
        })
        .await
        .0
    }
}

async fn create_directory(
    sftp: &RawSftpSession,
    path: &[u8],
    attrs: FileAttributes,
    pending: &mut Pending<'_>,
    rejected: &mut bool,
) -> Result<(), SftpMutation> {
    guards::Parents::capture(sftp, path).await?;
    let path = SftpString::from(path);
    guards::require_absent(sftp, &path).await?;
    pending
        .request(SftpRequest::Mkdir, async {
            let reply = sftp.mkdir(path, attrs).await;
            *rejected = matches!(&reply, Err(Error::Status(status))
                if status.status_code == StatusCode::Failure);
            reply
        })
        .await
        .map(|_| ())
}

async fn remove_source(
    sftp: &RawSftpSession,
    path: &[u8],
    expected: &FileAttributes,
    link_target: Option<&SftpString>,
    directory: bool,
    pending: &mut Pending<'_>,
) -> Result<(), SftpMutation> {
    guards::Parents::capture(sftp, path).await?;
    let path = SftpString::from(path);
    let actual = stage_attributes(sftp, &path).await?;
    if !matches_removal(expected, &actual, directory) {
        return Err(invalid("SFTP source changed before removal"));
    }
    verify_removal_link(sftp, &path, &actual, link_target).await?;
    if directory {
        pending
            .request(SftpRequest::Rmdir, sftp.rmdir(path))
            .await?;
    } else {
        pending
            .request(SftpRequest::Remove, sftp.remove(path))
            .await?;
    }
    Ok(())
}

async fn verify_removal_link(
    sftp: &RawSftpSession,
    path: &SftpString,
    actual: &FileAttributes,
    approved: Option<&SftpString>,
) -> Result<(), SftpMutation> {
    if actual.file_type() != FileType::Symlink {
        return Ok(());
    }
    let target =
        approved.ok_or_else(|| invalid("SFTP removal requires the approved symlink target"))?;
    link::verify_target(sftp, path, actual, target).await?;
    Ok(())
}

fn matches_removal(expected: &FileAttributes, actual: &FileAttributes, directory: bool) -> bool {
    if directory {
        // Removing children can change both size and mtime.
        expected.file_type() == FileType::Dir
            && actual.file_type() == FileType::Dir
            && same_named_permissions(expected, actual)
    } else {
        matches!(expected.file_type(), FileType::File | FileType::Symlink)
            && same_stage(expected, actual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use russh_sftp::{
        protocol::{Attrs, Status},
        server,
    };
    use std::sync::{Arc, Mutex};

    const SOURCE: &[u8] = b"/parent/source-\xff";
    const TARGET: &[u8] = b"../dangling-\xfe";

    #[derive(Clone)]
    struct MutationPeer {
        actual: Result<FileAttributes, StatusCode>,
        requests: Arc<Mutex<Vec<(&'static str, SftpString)>>>,
    }

    impl server::Handler for MutationPeer {
        type Error = server::StatusReply;

        fn unimplemented(&self) -> Self::Error {
            panic!("unexpected SFTP request");
        }

        async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
            self.requests.lock().unwrap().push(("LSTAT", path.clone()));
            let attrs = match path.as_bytes() {
                b"/" | b"/parent" => FileAttributes {
                    permissions: Some(0o40755),
                    ..FileAttributes::default()
                },
                SOURCE => self.actual.clone()?,
                _ => panic!("unexpected LSTAT path: {path:?}"),
            };
            Ok(Attrs { id, attrs })
        }

        async fn readlink(
            &mut self,
            id: u32,
            path: SftpString,
        ) -> Result<russh_sftp::protocol::Name, Self::Error> {
            self.requests.lock().unwrap().push(("READLINK", path));
            Ok(russh_sftp::protocol::Name {
                id,
                files: vec![russh_sftp::protocol::File::dummy(TARGET)],
            })
        }

        async fn mkdir(
            &mut self,
            id: u32,
            path: SftpString,
            attrs: FileAttributes,
        ) -> Result<Status, Self::Error> {
            let request = match attrs.permissions {
                None => "MKDIR",
                Some(0o700) => "private MKDIR",
                mode => panic!("unexpected MKDIR mode: {mode:?}"),
            };
            self.requests.lock().unwrap().push((request, path));
            Ok(success(id))
        }

        async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
            self.requests.lock().unwrap().push(("REMOVE", path));
            Ok(success(id))
        }

        async fn rmdir(&mut self, _: u32, path: SftpString) -> Result<Status, Self::Error> {
            self.requests.lock().unwrap().push(("RMDIR", path));
            Err(StatusCode::Failure.into())
        }
    }

    #[tokio::test]
    async fn trash_setup_requests_private_directory_mode_on_the_exact_path() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (session, peer) = crate::ssh::test_sftp::connect(MutationPeer {
            actual: Err(StatusCode::NoSuchFile),
            requests: requests.clone(),
        })
        .await;
        session
            .mkdir_sftp_operation(SOURCE, Some(0o700), None)
            .await
            .unwrap();
        assert_requests(Some("private MKDIR"), &requests.lock().unwrap());
        crate::ssh::test_sftp::finish(session, peer).await;
    }

    fn success(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        }
    }

    async fn mutation_session(
        actual: Result<FileAttributes, StatusCode>,
        requests: Arc<Mutex<Vec<(&'static str, SftpString)>>>,
    ) -> RawSftpSession {
        let (client, stream) = tokio::io::duplex(4096);
        server::run(stream, MutationPeer { actual, requests }).await;
        let sftp = RawSftpSession::new(client);
        sftp.init().await.unwrap();
        sftp
    }

    #[tokio::test]
    async fn mkdir_requires_definitive_absence_at_the_exact_creation_path() {
        for (stat, expected_error) in [
            (Err(StatusCode::NoSuchFile), None),
            (
                Ok(FileAttributes {
                    permissions: Some(0o120777),
                    ..Default::default()
                }),
                Some(io::ErrorKind::AlreadyExists),
            ),
            (
                Err(StatusCode::PermissionDenied),
                Some(io::ErrorKind::PermissionDenied),
            ),
        ] {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let sftp = mutation_session(stat, requests.clone()).await;
            let stopping = AtomicBool::new(false);
            let mut pending = pending_request(&stopping);
            let result = create_directory(
                &sftp,
                SOURCE,
                FileAttributes::default(),
                &mut pending,
                &mut false,
            )
            .await;
            match expected_error {
                None => result.unwrap(),
                Some(kind) => assert!(matches!(result, Err(SftpMutation::Failed(error))
                    if error.kind() == kind)),
            }
            let mutation = expected_error.is_none().then_some("MKDIR");
            assert_requests(mutation, &requests.lock().unwrap());
            assert_eq!(pending.progress.receipt.unresolved(), None);
            sftp.close_session().unwrap();
        }
    }

    #[tokio::test]
    async fn source_removal_rechecks_raw_path_and_preserves_server_rejection() {
        for (directory, changed, mutation) in [
            (false, false, Some("REMOVE")),
            (false, true, None),
            (true, true, Some("RMDIR")),
        ] {
            let expected = FileAttributes {
                permissions: Some(if directory { 0o40755 } else { 0o100644 }),
                mtime: Some(1),
                ..FileAttributes::default()
            };
            let mut actual = expected.clone();
            if changed {
                actual.mtime = Some(2);
            }
            let requests = Arc::new(Mutex::new(Vec::new()));
            let sftp = mutation_session(Ok(actual), requests.clone()).await;
            let stopping = AtomicBool::new(false);
            let mut pending = pending_request(&stopping);
            let result =
                remove_source(&sftp, SOURCE, &expected, None, directory, &mut pending).await;
            assert_removal(mutation, result, &requests.lock().unwrap());
            assert_eq!(pending.progress.receipt.unresolved(), None);
            sftp.close_session().unwrap();
        }
    }

    #[tokio::test]
    async fn unlink_checks_the_exact_approved_symlink_target() {
        for (target, accepted) in [
            (Some(SftpString::from(TARGET)), true),
            (
                Some(SftpString::from(b"../dangling-\xff".as_slice())),
                false,
            ),
            (None, false),
        ] {
            let attrs = FileAttributes {
                permissions: Some(0o120777),
                ..Default::default()
            };
            let requests = Arc::new(Mutex::new(Vec::new()));
            let sftp = mutation_session(Ok(attrs.clone()), requests.clone()).await;
            let stopping = AtomicBool::new(false);
            let mut pending = pending_request(&stopping);

            let result =
                remove_source(&sftp, SOURCE, &attrs, target.as_ref(), false, &mut pending).await;

            assert_eq!(result.is_ok(), accepted);
            assert_eq!(pending.progress.receipt.unresolved(), None);
            let commands = requests.lock().unwrap();
            assert_eq!(
                commands.iter().filter(|(op, _)| *op == "READLINK").count(),
                usize::from(target.is_some())
            );
            assert_eq!(
                commands.iter().filter(|(op, _)| *op == "REMOVE").count(),
                usize::from(accepted)
            );
            sftp.close_session().unwrap();
        }
    }

    fn pending_request(stopping: &AtomicBool) -> Pending<'_> {
        Pending::new(stopping, None)
    }

    fn assert_removal(
        mutation: Option<&str>,
        result: Result<(), SftpMutation>,
        requests: &[(&str, SftpString)],
    ) {
        match mutation {
            Some("REMOVE") => result.unwrap(),
            Some("RMDIR") => assert!(matches!(result, Err(SftpMutation::Failed(error))
                if error.kind() == io::ErrorKind::Other)),
            _ => assert!(matches!(result, Err(SftpMutation::Failed(error))
                if error.kind() == io::ErrorKind::InvalidInput)),
        }
        assert_requests(mutation, requests);
    }

    fn assert_requests(mutation: Option<&str>, requests: &[(&str, SftpString)]) {
        let mut ordered = vec![
            ("LSTAT", b"/".as_slice().into()),
            ("LSTAT", b"/parent".as_slice().into()),
            ("LSTAT", SOURCE.into()),
        ];
        ordered.extend(mutation.map(|operation| (operation, SOURCE.into())));
        assert_eq!(requests, ordered);
    }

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
