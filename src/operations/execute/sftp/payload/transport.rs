use super::*;
use crate::ssh::{Session, SftpDownloadScope, SftpVerification};
use russh_sftp::protocol::SftpString;

#[cfg(test)]
mod tests;

// The leaf owns verification, publication policy and recovery. The transport
// supplies observations and performs individual requests.
pub(in crate::operations::execute::sftp) type TransferControl<'a> =
    (&'a AtomicBool, Option<&'a mut dyn FnMut(PayloadProgress)>);

pub(in crate::operations::execute::sftp) trait Transport {
    type Stage: UploadStage;

    async fn stat(
        &mut self,
        path: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes>;
    async fn read_link(
        &mut self,
        path: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString>;
    async fn check_source_parents(
        &mut self,
        source: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()>;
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
        control: TransferControl<'_>,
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
        control: TransferControl<'_>,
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
    fn stages(&mut self, destination: &SftpPath) -> Option<&mut upload::StageBatch>;
    fn notify(&mut self) -> &mut dyn FnMut(Event) -> Decision;
    fn remote_error(&mut self, error: io::Error) -> Failure;
    async fn check_retry_reservation(&mut self, path: &OperationPath) -> safety::Result<()>;
}

impl<T: super::super::transport::TransferTransport> JobContext for Worker<'_, T> {
    fn cancel(&self) -> &AtomicBool {
        self.cancel
    }

    fn stream_context(&mut self) -> (&AtomicBool, &mut dyn FnMut(Event) -> Decision) {
        (self.cancel, self.notify)
    }

    fn stages(&mut self, destination: &SftpPath) -> Option<&mut upload::StageBatch> {
        let root = self.plan.sftp.as_ref()?.destination.as_ref()?;
        if destination.parent().as_ref() != Some(root) {
            return None;
        }
        Some(&mut self.stages)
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

    async fn check_retry_reservation(&mut self, path: &OperationPath) -> safety::Result<()> {
        Worker::check_retry_reservation(self, path).await
    }
}

pub(super) struct SessionTransport<'session, 'scope> {
    pub endpoints: Endpoints<'session, Session>,
    pub scope: Option<SftpDownloadScope<'scope>>,
}

#[cfg(test)]
impl<'session> SessionTransport<'session, 'static> {
    pub(super) fn single(source: &'session Session) -> Self {
        Self {
            endpoints: Endpoints {
                source,
                destination: None,
            },
            scope: None,
        }
    }
}

impl<'session, 'scope> Transport for SessionTransport<'session, 'scope> {
    type Stage = SftpStage<'session>;

    async fn stat(
        &mut self,
        path: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes> {
        if let Some(scope) = &self.scope {
            scope.lstat(path.as_bytes()).await
        } else {
            self.endpoints
                .for_path(path)
                .lstat_sftp_cancelled(path.as_bytes(), cancelled)
                .await
        }
    }

    async fn read_link(
        &mut self,
        path: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString> {
        self.endpoints
            .for_path(path)
            .read_link_sftp_cancelled(path.as_bytes(), cancelled)
            .await
    }

    async fn check_source_parents(
        &mut self,
        source: &SftpPath,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        let mut parent = source.parent();
        let mut directories = Vec::new();
        while let Some(directory) = parent {
            parent = directory.parent();
            directories.push(directory);
        }
        if self.scope.is_none() {
            let paths: Vec<_> = directories.iter().map(SftpPath::as_bytes).collect();
            self.endpoints
                .source
                .check_sftp_directories(&paths, cancelled)
                .await
        } else {
            for directory in &directories {
                if self.stat(directory, None).await?.file_type() != FileType::Dir {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Remote transfer ancestor is no longer a directory",
                    ));
                }
            }
            Ok(())
        }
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
        let session = self.endpoints.for_path(destination);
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
        control: TransferControl<'_>,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let (cancel, report) = control;
        let (destination, stage) = paths;
        let session = self.endpoints.for_path(destination);
        if self.endpoints.destination.is_some() {
            return cancellable(cancel, |cancelled| {
                session.stage_sftp_relay(
                    (self.endpoints.source, source.as_bytes(), expected),
                    (destination.as_bytes(), stage.as_bytes()),
                    options,
                    (cancelled, report),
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
                (cancelled, report),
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
        if let Some(scope) = &self.scope {
            scope.read(path.as_bytes(), size, sink).await
        } else {
            cancellable(cancel, |cancelled| {
                self.endpoints
                    .for_path(path)
                    .read_sftp_into(path.as_bytes(), size, sink, cancelled)
            })
            .await
        }
    }

    async fn stage(
        &mut self,
        paths: (&SftpPath, &SftpPath),
        reader: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        control: TransferControl<'_>,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let (cancel, report) = control;
        let (destination, stage) = paths;
        let session = self.endpoints.for_path(destination);
        cancellable(cancel, |cancelled| {
            session.stage_sftp_reserved(
                destination.as_bytes(),
                stage.as_bytes(),
                reader,
                size,
                options,
                (cancelled, report),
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
