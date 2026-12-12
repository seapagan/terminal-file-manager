//! Transport operations used by the executor. Payload staging stays with the Session adapter.
use super::*;
use std::path::Path;

#[cfg(test)]
pub(super) mod tests;

pub(super) trait TransferTransport: Sized {
    fn is_closed(&self) -> bool;
    async fn stat(&self, path: &[u8]) -> io::Result<FileAttributes>;
    async fn read_link(&self, path: &[u8]) -> io::Result<SftpString>;
    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = Entry> + use<Self>>;
    async fn mkdir(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
    async fn remove(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
    async fn rename(
        &self,
        source: &SftpPath,
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation>;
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
    fn is_closed(&self) -> bool {
        Session::is_closed(self)
    }

    async fn stat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.lstat_sftp(path).await
    }

    async fn read_link(&self, path: &[u8]) -> io::Result<SftpString> {
        self.read_link_sftp(path).await
    }

    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = Entry> + use<>> {
        let (_, children) = self.list_sftp_operation(path, cancelled).await?;
        Ok(children.map(|child| Entry::from_sftp(child, 0)))
    }

    async fn mkdir(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.mkdir_sftp_operation(path, cancelled).await
    }

    async fn remove(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        self.remove_sftp_operation(path, expected, directory, cancelled)
            .await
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
