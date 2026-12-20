use super::*;
use crate::ssh::{Session, SftpVerification};
use russh_sftp::protocol::SftpString;

#[cfg(test)]
mod tests;

// The leaf owns verification, publication policy and recovery. The transport
// supplies observations and performs individual requests.
pub(in crate::operations::execute::sftp) trait Transport {
    type Stage: UploadStage;

    async fn stat(&mut self, path: &SftpPath) -> io::Result<FileAttributes>;
    async fn read_link(&mut self, path: &SftpPath) -> io::Result<SftpString>;
    fn stage_path(&self, destination: &SftpPath) -> Result<Vec<u8>, SftpMutation>;
    async fn stage_link(
        &mut self,
        destination: &SftpPath,
        stage: &[u8],
        target: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure>;
    async fn stage_remote(
        &mut self,
        source: &SftpPath,
        expected: &FileAttributes,
        destination: (&SftpPath, &SftpPath),
        options: SftpStageOptions,
        streamed: bool,
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure>;
    async fn read(
        &mut self,
        path: &SftpPath,
        size: u64,
        sink: &mut (impl AsyncWrite + Unpin),
        cancel: &AtomicBool,
    ) -> io::Result<()>;
    async fn stage(
        &mut self,
        destination: (&SftpPath, &SftpPath),
        reader: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure>;
}

pub(in crate::operations::execute::sftp) type Publication<T> =
    Result<Option<T>, Box<(SftpMutation, SftpReceipt, Option<T>)>>;

pub(in crate::operations::execute::sftp) trait UploadStage:
    Sized
{
    fn attributes(&self) -> &FileAttributes;
    fn verification(&self) -> SftpVerification;
    fn approves(&self, previous: Option<&FileAttributes>) -> bool;
    async fn publish(
        self,
        destination: &SftpPath,
        mode: SftpCommit,
        cancel: &AtomicBool,
    ) -> Publication<Self>;
    async fn discard(self) -> Result<(), SftpMutation>;
}

// Keep job-side state and request borrowing independent. In production both
// point at the same authenticated session.
pub(in crate::operations::execute::sftp) trait JobContext {
    fn cancel(&self) -> &AtomicBool;
    fn stream_context(&mut self) -> (&AtomicBool, &mut dyn FnMut(Event) -> Decision);
    fn checksum(&self) -> bool;
    fn notify(&mut self) -> &mut dyn FnMut(Event) -> Decision;
    fn remote_error(&mut self, error: io::Error) -> Failure;
    async fn check_source_parents(&mut self, source: &SftpPath) -> safety::Result<()>;
}

impl<T: super::super::transport::TransferTransport> JobContext for Worker<'_, T> {
    fn cancel(&self) -> &AtomicBool {
        self.cancel
    }

    fn stream_context(&mut self) -> (&AtomicBool, &mut dyn FnMut(Event) -> Decision) {
        (self.cancel, self.notify)
    }

    fn checksum(&self) -> bool {
        self.options.checksum
    }

    fn notify(&mut self) -> &mut dyn FnMut(Event) -> Decision {
        self.notify
    }

    fn remote_error(&mut self, error: io::Error) -> Failure {
        Worker::remote_error(self, error)
    }

    async fn check_source_parents(&mut self, source: &SftpPath) -> safety::Result<()> {
        self.check_parents(&OperationPath::Sftp(source.clone()))
            .await
    }
}

pub(super) struct SessionTransport<'session> {
    pub source: &'session Session,
    pub destination: Option<(&'session Session, &'session SftpPath)>,
}

impl<'session> SessionTransport<'session> {
    pub(super) fn single(source: &'session Session) -> Self {
        Self {
            source,
            destination: None,
        }
    }

    fn session_for(&self, path: &SftpPath) -> &'session Session {
        match self.destination {
            Some((session, root)) if root.same_endpoint(path) => session,
            _ => self.source,
        }
    }
}

impl<'session> Transport for SessionTransport<'session> {
    type Stage = SftpStage<'session>;

    async fn stat(&mut self, path: &SftpPath) -> io::Result<FileAttributes> {
        self.session_for(path).lstat_sftp(path.as_bytes()).await
    }

    async fn read_link(&mut self, path: &SftpPath) -> io::Result<SftpString> {
        self.session_for(path).read_link_sftp(path.as_bytes()).await
    }

    fn stage_path(&self, destination: &SftpPath) -> Result<Vec<u8>, SftpMutation> {
        crate::ssh::private_sibling(destination.as_bytes())
    }

    async fn stage_link(
        &mut self,
        destination: &SftpPath,
        stage: &[u8],
        target: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let session = self.session_for(destination);
        cancellable(cancel, |cancelled| {
            session.stage_sftp_link(destination.as_bytes(), stage, target, cancelled)
        })
        .await
    }

    async fn stage_remote(
        &mut self,
        source: &SftpPath,
        expected: &FileAttributes,
        paths: (&SftpPath, &SftpPath),
        options: SftpStageOptions,
        streamed: bool,
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let (destination, stage) = paths;
        let session = self.session_for(destination);
        if self.destination.is_some() {
            return cancellable(cancel, |cancelled| {
                session.stage_sftp_relay(
                    (self.source, source.as_bytes(), expected),
                    (destination.as_bytes(), stage.as_bytes()),
                    options,
                    cancelled,
                )
            })
            .await;
        }
        cancellable(cancel, |cancelled| {
            session.stage_sftp_copy(
                source.as_bytes(),
                expected,
                (destination.as_bytes(), stage.as_bytes()),
                options,
                streamed,
                cancelled,
            )
        })
        .await
    }

    async fn read(
        &mut self,
        path: &SftpPath,
        size: u64,
        sink: &mut (impl AsyncWrite + Unpin),
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        cancellable(cancel, |cancelled| {
            self.session_for(path)
                .read_sftp_into(path.as_bytes(), size, sink, cancelled)
        })
        .await
    }

    async fn stage(
        &mut self,
        paths: (&SftpPath, &SftpPath),
        reader: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let (destination, stage) = paths;
        let session = self.session_for(destination);
        cancellable(cancel, |cancelled| {
            session.stage_sftp_reserved(
                destination.as_bytes(),
                stage.as_bytes(),
                reader,
                size,
                options,
                cancelled,
            )
        })
        .await
    }
}

impl UploadStage for SftpStage<'_> {
    fn attributes(&self) -> &FileAttributes {
        self.attributes()
    }

    fn verification(&self) -> SftpVerification {
        self.verification()
    }

    fn approves(&self, previous: Option<&FileAttributes>) -> bool {
        self.require_destination(previous).is_ok()
    }

    async fn publish(
        self,
        destination: &SftpPath,
        mode: SftpCommit,
        cancel: &AtomicBool,
    ) -> Publication<Self> {
        cancellable(cancel, |cancelled| {
            self.publish_with_stage(destination.as_bytes(), mode, cancelled)
        })
        .await
        .map(|publication| publication.remaining_stage)
        .map_err(|rejection| {
            let (failure, stage) = *rejection;
            Box::new((failure.error, failure.receipt, stage))
        })
    }

    async fn discard(self) -> Result<(), SftpMutation> {
        self.discard(None).await
    }
}
