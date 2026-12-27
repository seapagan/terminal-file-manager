//! Transport operations used by the executor. Payload staging stays with the Session adapter.
use super::*;
use std::path::Path;

#[cfg(test)]
pub(super) mod tests;

pub(in crate::operations::execute::sftp) struct Endpoints<'a, T> {
    pub source: &'a T,
    pub destination: Option<(&'a T, &'a SftpPath)>,
}

impl<T> Copy for Endpoints<'_, T> {}

impl<T> Clone for Endpoints<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T> Endpoints<'a, T> {
    pub fn new(source: &'a T, destination: Option<&'a T>, plan: &'a Plan) -> Self {
        let destination = destination.map(|session| {
            let root = plan
                .sftp
                .as_ref()
                .and_then(|route| route.destination.as_ref())
                .expect("relay destination");
            (session, root)
        });
        Self {
            source,
            destination,
        }
    }

    pub fn for_path(&self, path: &SftpPath) -> &'a T {
        match self.destination {
            Some((session, root)) if root.same_endpoint(path) => session,
            _ => self.source,
        }
    }
}

pub(super) trait TransferTransport: Sized {
    fn is_closed(&self) -> bool;
    fn prioritize_transfer(&self) -> Option<crate::ssh::capabilities::TransferGuard> {
        None
    }
    fn is_win32_openssh(&self) -> bool {
        false
    }
    async fn stat(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes>;
    async fn stat_group(
        &self,
        paths: &[&[u8]],
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Vec<io::Result<FileAttributes>>> {
        let mut results = Vec::with_capacity(paths.len());
        for path in paths {
            results.push(self.stat(path, None).await);
        }
        Ok(results)
    }
    async fn check_directories(
        &self,
        paths: &[&[u8]],
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        for path in paths {
            if self.stat(path, None).await?.file_type() != FileType::Dir {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Remote transfer ancestor is no longer a directory",
                ));
            }
        }
        Ok(())
    }
    async fn read_link(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString>;
    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = (Entry, FileAttributes)> + use<Self>>;
    async fn validate_preview(
        &self,
        preview: &crate::operations::Preview,
        roots: &[SftpPath],
        cancel: &AtomicBool,
        classify: &mut impl FnMut(io::Error) -> Failure,
    ) -> Result<()> {
        preview
            .validate_sftp_roots(roots, self, cancel, classify)
            .await
    }
    async fn vacant_copy_name(
        &self,
        parent: &[u8],
        filename: &[u8],
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Option<Vec<u8>>> {
        for number in 1..=10_000 {
            let mut name = filename.to_vec();
            name.extend_from_slice(format!(" (copy {number})").as_bytes());
            let mut path = parent.to_vec();
            if path != b"/" {
                path.push(b'/');
            }
            path.extend_from_slice(&name);
            match self.stat(&path, None).await {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(name)),
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
    async fn mkdir(
        &self,
        path: &[u8],
        mode: Option<u32>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), MkdirFailure>;
    async fn remove(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
    async fn chmod(
        &self,
        path: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        mode: u32,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
    async fn trash(
        worker: &mut Worker<'_, Self>,
        source: &crate::operations::preview::SftpPreviewEntry,
        approved: &crate::operations::trash::ApprovedTrash,
        result: &mut EntryResult,
    ) -> Result<()>;

    async fn create_empty(
        worker: &mut Worker<'_, Self>,
        destination: &SftpPath,
        result: &mut EntryResult,
    ) -> Result<()>;
    async fn rename(
        &self,
        source: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
    async fn rename_case(
        &self,
        _source: &SftpPath,
        _expected: &FileAttributes,
        _link_target: Option<&SftpString>,
        _destination: &SftpPath,
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        Err(SftpMutation::Failed(io::Error::new(
            io::ErrorKind::Unsupported,
            "SFTP case-only rename is unavailable",
        )))
    }
    async fn copy_remote(
        worker: &mut Worker<'_, Self>,
        source: &Item,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        streamed: bool,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded>;
    async fn upload(
        worker: &mut Worker<'_, Self>,
        source: &Entry,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded>;
    async fn download(
        worker: &mut Worker<'_, Self>,
        source: &SftpPath,
        attrs: &FileAttributes,
        destination: &Path,
        previous: Option<&Entry>,
        result: &mut EntryResult,
    ) -> Result<Entry>;
}

impl TransferTransport for Session {
    async fn stat_group(
        &self,
        paths: &[&[u8]],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Vec<io::Result<FileAttributes>>> {
        self.lstat_sftp_group(paths, cancelled).await
    }

    fn prioritize_transfer(&self) -> Option<crate::ssh::capabilities::TransferGuard> {
        Some(self.prioritize_transfer())
    }

    fn is_closed(&self) -> bool {
        Session::is_closed(self)
    }

    fn is_win32_openssh(&self) -> bool {
        Session::is_win32_openssh(self)
    }

    async fn stat(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes> {
        self.lstat_sftp_cancelled(path, cancelled).await
    }

    async fn check_directories(
        &self,
        paths: &[&[u8]],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        self.check_sftp_directories(paths, cancelled).await
    }

    async fn read_link(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString> {
        self.read_link_sftp_cancelled(path, cancelled).await
    }

    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = (Entry, FileAttributes)> + use<>> {
        let (_, children) = self.list_sftp_operation(path, cancelled).await?;
        Ok(children.map(|child| {
            let attributes = child.metadata();
            (Entry::from_sftp(child, 0), attributes)
        }))
    }

    async fn validate_preview(
        &self,
        preview: &crate::operations::Preview,
        roots: &[SftpPath],
        cancel: &AtomicBool,
        classify: &mut impl FnMut(io::Error) -> Failure,
    ) -> Result<()> {
        crate::operations::preview::scoped(self, cancel, async |wire| {
            preview
                .validate_sftp_roots(roots, wire, cancel, &mut *classify)
                .await
        })
        .await
        .map_err(classify)?
    }

    async fn vacant_copy_name(
        &self,
        parent: &[u8],
        filename: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Option<Vec<u8>>> {
        self.vacant_sftp_copy_name(parent, filename, cancelled)
            .await
    }

    async fn mkdir(
        &self,
        path: &[u8],
        mode: Option<u32>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), MkdirFailure> {
        // The worker supplies private permissions for transfer directories only.
        match mode {
            Some(mode) => self.mkdir_sftp_transfer(path, mode, cancelled).await,
            None => self
                .mkdir_sftp_operation(path, None, cancelled)
                .await
                .map_err(MkdirFailure::Mutation),
        }
    }

    async fn remove(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.remove_sftp_operation(path, expected, link_target, directory, cancelled)
            .await
    }

    async fn chmod(
        &self,
        path: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        mode: u32,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.chmod_sftp_operation(path.as_bytes(), expected, link_target, mode, cancelled)
            .await
    }

    async fn trash(
        worker: &mut Worker<'_, Self>,
        source: &crate::operations::preview::SftpPreviewEntry,
        approved: &crate::operations::trash::ApprovedTrash,
        result: &mut EntryResult,
    ) -> Result<()> {
        super::trash::send_trash(worker, source, approved, result).await
    }

    async fn create_empty(
        worker: &mut Worker<'_, Self>,
        destination: &SftpPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        payload::upload::create_empty(worker, destination, result).await
    }

    async fn rename(
        &self,
        source: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.rename_sftp_operation(
            source.as_bytes(),
            expected,
            link_target.map(SftpString::as_bytes),
            destination.as_bytes(),
            previous,
            cancelled,
        )
        .await
    }

    async fn rename_case(
        &self,
        source: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        destination: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.rename_sftp_case(
            source.as_bytes(),
            expected,
            link_target.map(SftpString::as_bytes),
            destination.as_bytes(),
            cancelled,
        )
        .await
    }

    async fn copy_remote(
        worker: &mut Worker<'_, Self>,
        source: &Item,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        streamed: bool,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded> {
        payload::same_endpoint::copy(worker, source, destination, previous, streamed, result).await
    }

    async fn upload(
        worker: &mut Worker<'_, Self>,
        source: &Entry,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded> {
        payload::upload(worker, source, destination, previous, result).await
    }

    async fn download(
        worker: &mut Worker<'_, Self>,
        source: &SftpPath,
        attrs: &FileAttributes,
        destination: &Path,
        previous: Option<&Entry>,
        result: &mut EntryResult,
    ) -> Result<Entry> {
        payload::download(worker, source, attrs, destination, previous, result).await
    }
}

impl<T: TransferTransport> crate::operations::preview::SftpPreviewSource for T {
    async fn lstat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.stat(path, None).await
    }

    async fn readlink(&self, path: &[u8]) -> io::Result<SftpString> {
        self.read_link(path, None).await
    }

    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = Entry> + use<T>> {
        Ok(TransferTransport::list(self, path, cancelled)
            .await?
            .map(|(entry, _)| entry))
    }
}
