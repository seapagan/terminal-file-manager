use super::transport::TransferControl;
use super::{transport::Publication, *};
use crate::ssh::{Authentication, FilesystemIdentity, SftpVerification, endpoint::Endpoint};
use russh::keys::ssh_key::Fingerprint;
use russh_sftp::protocol::SftpString;
use std::{collections::VecDeque, rc::Rc, sync::atomic::Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(in crate::operations::execute::sftp) const MTIME: u32 = 1_700_000_000;
pub(in crate::operations::execute::sftp) const REMOTE: &[u8] = b"/dir/item";
pub(in crate::operations::execute::sftp) const SAME_SOURCE: &[u8] = b"/source/item";
pub(in crate::operations::execute::sftp) const STAGE: &[u8] = b"/dir/.stage";

pub(in crate::operations::execute::sftp) fn remote(raw: &[u8]) -> SftpPath {
    SftpPath::new(
        Endpoint::parse("fixture@offline").unwrap(),
        FilesystemIdentity {
            host_key: Fingerprint::Sha256([7; 32]),
            authentication: Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

pub(in crate::operations::execute::sftp) fn regular(size: usize) -> FileAttributes {
    FileAttributes {
        size: Some(size as u64),
        permissions: Some(0o100640),
        mtime: Some(MTIME),
        atime: Some(MTIME + 2),
        ..FileAttributes::default()
    }
}

pub(in crate::operations::execute::sftp) fn payload() -> Vec<u8> {
    (0..CHUNK * 2 + 17).map(|i| (i % 251) as u8).collect()
}

pub(in crate::operations::execute::sftp) fn result(
    local: &Path,
    upload: bool,
    kind: EntryKind,
) -> EntryResult {
    let mut source = OperationPath::Local(local.to_owned());
    let mut destination = OperationPath::Sftp(remote(REMOTE));
    if !upload {
        std::mem::swap(&mut source, &mut destination);
    }
    EntryResult {
        trash: None,
        recovery: None,
        source,
        destination: Some(destination),
        kind,
        outcome: Outcome::Completed,
        bytes: 0,
        checksum_verified: false,
        destination_committed: false,
        created_directory: false,
        retry_directory: None,
        inspection: None,
        detail: String::new(),
    }
}

pub(in crate::operations::execute::sftp) fn evidence(result: &EntryResult) -> &SftpRecovery {
    let Some(Recovery::Sftp(evidence)) = &result.recovery else {
        panic!("expected SFTP recovery evidence");
    };
    evidence
}

pub(super) fn record_progress(
    event: Event,
    route: &(OperationPath, OperationPath),
    progress: &mut Vec<(Stage, u64)>,
) {
    let Event::Progress {
        source,
        destination,
        stage,
        bytes,
        ..
    } = event
    else {
        panic!("expected progress event");
    };
    assert_eq!(
        (source.as_ref(), destination.as_ref()),
        (&route.0, &route.1)
    );
    progress.push((stage, bytes));
}

pub(super) fn assert_transfer_progress(progress: &[(Stage, u64)], size: u64) {
    let (payload, stages) = progress.split_at(progress.len().checked_sub(4).unwrap());
    assert_eq!(payload.first(), Some(&(Stage::Transferring, CHUNK as u64)));
    assert_eq!(payload.last(), Some(&(Stage::Transferring, size)));
    assert!(
        payload
            .iter()
            .all(|&(stage, _)| stage == Stage::Transferring)
    );
    assert!(payload.windows(2).all(|pair| pair[0].1 < pair[1].1));
    assert_eq!(
        stages,
        [
            Stage::Verifying,
            Stage::Verified,
            Stage::Publishing,
            Stage::Committed
        ]
        .map(|stage| (stage, size))
    );
}

pub(in crate::operations::execute::sftp) struct Job<F> {
    pub cancel: Rc<AtomicBool>,
    pub checksum: bool,
    pub notify: F,
    pub errors: Vec<io::ErrorKind>,
    pub batch: Option<upload::StageBatch>,
    pub cancel_during_retry_check: bool,
}

impl<F: FnMut(Event) -> Decision> Job<F> {
    pub fn new(checksum: bool, notify: F) -> Self {
        Self {
            checksum,
            notify,
            cancel: Rc::default(),
            errors: Vec::new(),
            batch: None,
            cancel_during_retry_check: false,
        }
    }
}

impl<F: FnMut(Event) -> Decision> JobContext for Job<F> {
    fn cancel(&self) -> &AtomicBool {
        &self.cancel
    }

    fn stream_context(&mut self) -> (&AtomicBool, &mut dyn FnMut(Event) -> Decision) {
        (&self.cancel, &mut self.notify)
    }

    fn checksum(&self) -> bool {
        self.checksum
    }

    fn notify(&mut self) -> &mut dyn FnMut(Event) -> Decision {
        &mut self.notify
    }

    fn remote_error(&mut self, error: io::Error) -> Failure {
        self.errors.push(error.kind());
        error.into()
    }

    fn stages(&mut self, _: &SftpPath) -> Option<&mut upload::StageBatch> {
        self.batch.as_mut()
    }

    async fn check_retry_reservation(&mut self, _path: &OperationPath) -> safety::Result<()> {
        if self.cancel_during_retry_check {
            self.cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::operations::execute::sftp) struct Wire {
    pub parent_checks: usize,
    pub parent_error: Option<io::ErrorKind>,
    pub stats: VecDeque<io::Result<FileAttributes>>,
    pub links: VecDeque<io::Result<SftpString>>,
    pub download: Option<(Vec<u8>, io::Result<()>)>,
    pub upload: Option<Result<StageHandle, SftpStageFailure>>,
    pub uploaded: Vec<u8>,
    pub link_uploaded: Option<Vec<u8>>,
    pub remote_streamed: Option<bool>,
    pub options: Option<SftpStageOptions>,
}

impl Transport for Wire {
    type Stage = StageHandle;

    async fn stat(
        &mut self,
        path: &SftpPath,
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes> {
        assert!(matches!(path.as_bytes(), REMOTE | SAME_SOURCE));
        self.stats.pop_front().expect("unexpected stat")
    }

    async fn read_link(
        &mut self,
        path: &SftpPath,
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString> {
        assert!(matches!(path.as_bytes(), REMOTE | SAME_SOURCE));
        self.links.pop_front().expect("unexpected readlink")
    }

    async fn check_source_parents(
        &mut self,
        path: &SftpPath,
        _cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        assert!(matches!(path.as_bytes(), REMOTE | SAME_SOURCE));
        self.parent_checks += 1;
        self.parent_error
            .take()
            .map_or(Ok(()), |kind| Err(kind.into()))
    }

    fn stage_path(&self, destination: &SftpPath) -> Result<Vec<u8>, SftpMutation> {
        assert_eq!(destination.as_bytes(), REMOTE);
        Ok(STAGE.into())
    }

    async fn stage_link(
        &mut self,
        path: &SftpPath,
        stage: &[u8],
        target: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Self::Stage, SftpStageFailure> {
        assert_eq!(path.as_bytes(), REMOTE);
        assert_eq!(stage, STAGE);
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(self.link_uploaded.replace(target.to_vec()).is_none());
        let handle = self.upload.take().expect("unexpected link stage")?;
        handle.operations.borrow_mut().push("create");
        Ok(handle)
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
        let (cancel, _) = control;
        let (destination, stage) = paths;
        assert_eq!(source.as_bytes(), SAME_SOURCE);
        assert_eq!(destination.as_bytes(), REMOTE);
        assert_eq!(stage.as_bytes(), STAGE);
        assert_eq!(expected.file_type(), FileType::File);
        assert!(!cancel.load(Ordering::Relaxed));
        assert!(self.remote_streamed.replace(streamed).is_none());
        self.options = Some(options);
        self.upload.take().expect("unexpected remote stage")
    }

    async fn read(
        &mut self,
        path: &SftpPath,
        _: u64,
        sink: &mut (impl AsyncWrite + Unpin),
        _: &AtomicBool,
    ) -> io::Result<()> {
        assert_eq!(path.as_bytes(), REMOTE);
        let (body, result) = self.download.take().expect("unexpected download");
        let mut remaining = body.as_slice();
        while !remaining.is_empty() {
            let written = sink.write(remaining).await?;
            assert_eq!(written, remaining.len().min(CHUNK));
            remaining = &remaining[written..];
        }
        sink.shutdown().await?;
        result
    }

    async fn stage(
        &mut self,
        paths: (&SftpPath, &SftpPath),
        mut reader: impl AsyncRead + Unpin,
        size: u64,
        options: SftpStageOptions,
        control: TransferControl<'_>,
    ) -> Result<Self::Stage, SftpStageFailure> {
        let (cancel, mut report) = control;
        let (destination, path) = paths;
        assert_eq!(destination.as_bytes(), REMOTE);
        assert_eq!(path.as_bytes(), STAGE);
        self.options = Some(options);
        let stage = self.upload.take().expect("unexpected upload")?;
        let mut buffer = vec![0; CHUNK * 2];
        while (self.uploaded.len() as u64) < size {
            let count = reader.read(&mut buffer).await.unwrap();
            assert_eq!(
                count as u64,
                (size - self.uploaded.len() as u64).min(CHUNK as u64)
            );
            self.uploaded.extend_from_slice(&buffer[..count]);
            if let Some(report) = &mut report {
                report(PayloadProgress::Acknowledged(self.uploaded.len() as u64));
            }
            if cancel.load(Ordering::Relaxed) {
                let error = reader.read(&mut buffer).await.unwrap_err();
                return Err(SftpStageFailure {
                    stage_removed: false,
                    receipt: Default::default(),
                    path: STAGE.into(),
                    writer: SftpWriterState::Closed,
                    acknowledged_bytes: self.uploaded.len() as u64,
                    error: SftpMutation::Failed(error),
                });
            }
        }
        assert_eq!(reader.read(&mut buffer).await.unwrap(), 0);
        if let Some(report) = report {
            report(PayloadProgress::Verifying(size));
        }
        Ok(stage)
    }
}

pub(in crate::operations::execute::sftp) struct StageHandle {
    pub attributes: FileAttributes,
    pub verification: SftpVerification,
    pub approves: bool,
    pub previous: Option<FileAttributes>,
    pub publication: Result<bool, (SftpMutation, bool)>,
    pub cleanup: Result<(), SftpMutation>,
    pub operations: Rc<std::cell::RefCell<Vec<&'static str>>>,
}

impl StageHandle {
    pub fn new(attributes: FileAttributes) -> Self {
        Self {
            attributes,
            verification: SftpVerification {
                checksum_verified: true,
                metadata_supported: true,
                file_synced: false,
            },
            approves: true,
            previous: None,
            publication: Ok(true),
            cleanup: Ok(()),
            operations: Rc::default(),
        }
    }
}

impl UploadStage for StageHandle {
    fn attributes(&self) -> &FileAttributes {
        &self.attributes
    }

    fn verification(&self) -> SftpVerification {
        self.verification
    }

    fn approves(&self, previous: Option<&FileAttributes>) -> bool {
        match (previous, self.previous.as_ref()) {
            (Some(actual), Some(expected)) => assert!(same_named_entry(expected, actual)),
            (None, None) => {}
            _ => panic!("unexpected approved destination"),
        }
        self.approves
    }

    async fn publish(
        mut self,
        path: &SftpPath,
        mode: SftpCommit,
        _: &AtomicBool,
    ) -> Publication<Self> {
        assert_eq!(path.as_bytes(), REMOTE);
        self.operations.borrow_mut().push(match mode {
            SftpCommit::Publish => "publish",
            SftpCommit::Replace => "replace",
        });
        match std::mem::replace(&mut self.publication, Ok(false)) {
            Ok(remaining) => Ok(remaining.then_some(self)),
            Err((error, remaining)) => Err(Box::new((
                error,
                SftpReceipt::default(),
                remaining.then_some(self),
            ))),
        }
    }

    async fn discard(self) -> Result<(), SftpMutation> {
        self.operations.borrow_mut().push("discard");
        self.cleanup
    }
}

#[test]
fn unavailable_mtime_does_not_report_an_unrequested_access_time() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut source = fs::inspect(file.path());
    source.accessed = Some(SystemTime::UNIX_EPOCH);
    let outside_range = SystemTime::UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX) + 1);
    for modified in [None, Some(outside_range)] {
        source.modified = modified;
        let mut entry = result(file.path(), true, source.kind);
        let options = upload::upload_options(&source, false, &mut entry);
        assert_eq!(options.times, None);
        upload::report_upload_atime(&source, &regular(0), &mut entry);
        assert!(entry.detail.contains("Source timestamps are unavailable"));
        assert!(!entry.detail.contains("requested access timestamp"));
    }
}

#[tokio::test]
async fn upload_rejects_a_replaced_parent_even_when_the_source_file_is_unchanged() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("parent");
    let replacement = root.path().join("replacement");
    let saved = root.path().join("saved");
    fs::create_dir(&parent).unwrap();
    fs::create_dir(&replacement).unwrap();
    let path = parent.join("upload");
    let bytes = b"original";
    fs::write(&path, bytes).unwrap();
    fs::hard_link(&path, replacement.join("upload")).unwrap();
    let source = crate::fs::inspect(&path);
    let mut result = result(&path, true, EntryKind::File);
    let stage = StageHandle::new(regular(bytes.len()));
    let operations = stage.operations.clone();
    let mut wire = Wire {
        upload: Some(Ok(stage)),
        ..Default::default()
    };
    let mut job = Job::new(false, |event| {
        if matches!(
            event,
            Event::Progress {
                stage: Stage::Verified,
                ..
            }
        ) {
            fs::rename(&parent, &saved).unwrap();
            fs::rename(&replacement, &parent).unwrap();
        }
        Decision::Replace
    });

    let error = upload::upload_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        None,
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(!result.destination_committed);
    assert!(result.recovery.is_none());
    safety::revalidate(&source, true).unwrap();
    assert_eq!(fs::read(saved.join("upload")).unwrap(), bytes);
}
