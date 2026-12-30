use super::*;
use std::cell::Cell;

#[tokio::test]
async fn preview_rejects_unapproved_and_differently_authenticated_roots() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, parent) = roots(&wire, &session, &[TREE]);
    let cancel = AtomicBool::new(false);
    let preview = Preview::capture_sftp(&plan, &session, &cancel)
        .await
        .unwrap();
    let other_host = path(b"/parent/tree");
    assert!(preview.sftp_entries(&other_host).is_none());
    for root in [parent.child(b"sibling").unwrap(), other_host] {
        let error = preview
            .validate_sftp_root(&root, &session, &cancel, Into::into)
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Changed);
        assert_eq!(
            error.detail,
            "SFTP root is missing from the approved preview; review a fresh preview"
        );
    }
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_refuses_duplicate_roots_before_counting() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, _) = roots(&wire, &session, &[TREE, TREE]);
    let error = Preview::capture_sftp(&plan, &session, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(error.detail.contains("overlapping roots"));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_requires_current_root_metadata_and_reports_a_disappeared_operand() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let raw = b"/parent/sibling";
    let (plan, _) = roots(&wire, &session, &[raw]);
    let cancel = AtomicBool::new(false);
    wire.insert(raw, 0o100644, Some(6), None);
    let changed = Preview::capture_sftp(&plan, &session, &cancel)
        .await
        .unwrap_err();
    assert_eq!(changed.outcome, Outcome::Changed);
    assert!(changed.detail.contains("source changed before preview"));

    wire.nodes.lock().unwrap().remove(raw.as_slice());
    let missing = Preview::capture_sftp(&plan, &session, &cancel)
        .await
        .unwrap_err();
    assert_eq!(missing.outcome, Outcome::Changed);
    assert!(missing.detail.contains("entry disappeared"));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_refuses_special_descendants_instead_of_returning_partial_counts() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, _) = roots(&wire, &session, &[TREE]);
    wire.insert(b"/parent/tree/pipe", 0o010644, Some(0), None);
    let error = Preview::capture_sftp(&plan, &session, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert!(
        error
            .detail
            .contains("Unsupported or unclassified SFTP preview entry")
    );
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_rejects_an_overflowing_server_size_total() {
    let wire = wire();
    wire.insert(b"/parent/sibling", 0o100644, Some(u64::MAX), None);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, _) = roots(&wire, &session, &[TREE, b"/parent/sibling"]);
    let error = Preview::capture_sftp(&plan, &session, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(error.detail.contains("Size overflow"));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn stat_failure_preserves_the_server_error_instead_of_marking_an_entry_missing() {
    let cancel = AtomicBool::new(false);
    let session = Probe::new(&cancel, Scenario::Denied);
    let mut scan = Scan {
        classify: safety::Failure::from,
        session: &session,
        cancel: &cancel,
    };
    let error = scan.root(&path(TREE), None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(error.detail, "fixture LSTAT denied");
}

#[tokio::test]
async fn preview_rejects_a_link_whose_metadata_changes_during_readlink() {
    let cancel = AtomicBool::new(false);
    let session = Probe::new(&cancel, Scenario::ChangedLink);
    let mut scan = Scan {
        classify: safety::Failure::from,
        session: &session,
        cancel: &cancel,
    };
    let error = scan.root(&path(LINK), None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(error.detail.contains("entry changed during preview"));
}

#[tokio::test]
async fn preview_disappearance_after_stat_stops_at_readlink_or_listing() {
    for raw in [LINK, TREE] {
        let cancel = AtomicBool::new(false);
        let session = Probe::new(&cancel, Scenario::Disappeared);
        let mut scan = Scan {
            classify: safety::Failure::from,
            session: &session,
            cancel: &cancel,
        };
        let error = scan.root(&path(raw), None).await.unwrap_err();
        assert!(session.observed.get());
        assert_eq!(error.outcome, Outcome::Changed);
        assert!(error.detail.contains("entry disappeared"));
    }
}

#[tokio::test]
async fn preview_forwards_cancellation_to_an_inflight_directory_listing() {
    let cancel = AtomicBool::new(false);
    let session = Probe::new(&cancel, Scenario::CancelListing);
    let mut scan = Scan {
        classify: safety::Failure::from,
        session: &session,
        cancel: &cancel,
    };
    let error = tokio::time::timeout(Duration::from_secs(2), scan.root(&path(TREE), None))
        .await
        .expect("listing waits for the preview cancellation signal")
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Cancelled);
    assert!(session.observed.get());
}

#[tokio::test]
async fn listing_denial_fails_the_subtree_instead_of_approving_an_empty_directory() {
    let cancel = AtomicBool::new(false);
    let session = Probe::new(&cancel, Scenario::ListDenied);
    let mut scan = Scan {
        classify: safety::Failure::from,
        session: &session,
        cancel: &cancel,
    };
    let error = scan.root(&path(TREE), None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert_eq!(error.detail, "fixture directory listing denied");
}

#[test]
fn listing_does_not_include_protocol_dot_entries_in_approved_paths() {
    let parent = path(TREE);
    let children = [
        Entry::from_sftp_metadata(
            b"/parent/tree/.".as_slice().into(),
            ".".into(),
            Default::default(),
            0,
        ),
        Entry::from_sftp_metadata(
            b"/parent/tree/..".as_slice().into(),
            "..".into(),
            Default::default(),
            1,
        ),
        Entry::from_sftp_metadata(LINK.into(), "link".into(), Default::default(), 2),
    ];
    assert_eq!(
        child_paths(&parent, children.into_iter()).unwrap(),
        [parent.child(b"link").unwrap()]
    );
}

#[derive(Clone, Copy)]
enum Scenario {
    Denied,
    ChangedLink,
    Disappeared,
    CancelListing,
    ListDenied,
}

struct Probe<'a> {
    scenario: Scenario,
    cancel: &'a AtomicBool,
    observed: Cell<bool>,
}

impl<'a> Probe<'a> {
    fn new(cancel: &'a AtomicBool, scenario: Scenario) -> Self {
        Self {
            scenario,
            cancel,
            observed: Cell::new(false),
        }
    }
}

impl<'a> SftpPreviewSource for Probe<'a> {
    async fn lstat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        if matches!(self.scenario, Scenario::Denied) && path == TREE {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "fixture LSTAT denied",
            ));
        }
        let mode = if path == LINK { 0o120777 } else { 0o40755 };
        Ok(FileAttributes {
            permissions: Some(mode),
            mtime: Some(if self.observed.get() { 43 } else { 42 }),
            ..Default::default()
        })
    }

    async fn readlink(&self, path: &[u8]) -> io::Result<SftpString> {
        assert_eq!(path, LINK);
        assert!(!self.observed.replace(true));
        if matches!(self.scenario, Scenario::Disappeared) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(TARGET.into())
    }

    async fn list(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = Entry> + use<'a>> {
        assert_eq!(path, TREE);
        if matches!(self.scenario, Scenario::Disappeared) {
            assert!(!self.observed.replace(true));
            return Err(io::ErrorKind::NotFound.into());
        }
        if matches!(self.scenario, Scenario::ListDenied) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "fixture directory listing denied",
            ));
        }
        assert!(matches!(self.scenario, Scenario::CancelListing));
        self.cancel.store(true, Ordering::Relaxed);
        cancelled.unwrap().await.unwrap();
        self.observed.set(true);
        Ok(std::iter::empty())
    }
}

fn path(raw: &[u8]) -> SftpPath {
    SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse("fixture@other-host").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([5; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

#[tokio::test]
async fn queue_rejects_remote_permission_approval_as_a_deletion_preview() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let session = Arc::new(session);
    let (mut plan, _) = roots(&wire, &session, &[b"/parent/sibling"]);
    plan.operation = Operation::Permissions(0o600);
    let capture_error = Preview::capture_sftp(&plan, &*session, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(
        capture_error
            .detail
            .contains("requires selected remote roots")
    );
    let lease = Arc::clone(&session);
    tokio::task::spawn_blocking(move || {
        let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
        pool.attach_sftp(lease);
        let approval = plan.clone().approve_sftp_mutation(&pool).unwrap();
        let mut queue = Queue::new().unwrap();
        let error = queue.preview_sftp(approval).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires an approved remote deletion")
        );
        assert!(queue.preview(plan).is_err());
        assert!(queue.next(Duration::ZERO).is_none());
    })
    .await
    .unwrap();
    test_sftp::finish(Arc::try_unwrap(session).ok().unwrap(), peer).await;
}

#[tokio::test]
async fn queued_preview_reports_that_its_original_lease_closed() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let session = Arc::new(session);
    let (plan, parent) = roots(&wire, &session, &[TREE]);
    let lease = Arc::clone(&session);
    let (approved, ready) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
        pool.attach_sftp(lease);
        let approval = plan.approve_sftp_mutation(&pool).unwrap();
        approved.send(()).unwrap();
        paused.blocking_recv().unwrap();
        finished_preview_failure(approval)
    });

    ready.await.unwrap();
    peer.handle()
        .disconnect(
            russh::Disconnect::ByApplication,
            "fixture closed".into(),
            String::new(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !session.is_closed() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("client observes the closed SSH connection");
    resume.send(()).unwrap();
    let record = worker.await.unwrap();
    assert_closed_preview(&record, &parent);
}

fn assert_closed_preview(record: &crate::operations::Record, parent: &SftpPath) {
    assert_eq!(record.entries.len(), 1);
    let entry = &record.entries[0];
    assert_eq!(
        entry.source,
        OperationPath::Sftp(parent.child(b"tree").unwrap())
    );
    assert_eq!(entry.outcome, Outcome::Failed);
    assert!(
        entry
            .detail
            .contains("Approved SSH preview connection unavailable")
    );
}

fn finished_preview_failure(
    approval: crate::operations::SftpApproval,
) -> crate::operations::Record {
    let mut queue = Queue::new().unwrap();
    let id = queue.preview_sftp(approval).unwrap();
    assert!(
        matches!(queue.next(Duration::from_secs(5)), Some(Update::Started { id: started }) if started == id)
    );
    let Some(Update::Finished {
        id: finished,
        record,
    }) = queue.next(Duration::from_secs(5))
    else {
        panic!("failed preview must report its stopped record");
    };
    assert_eq!(finished, id);
    record
}

#[tokio::test]
async fn deletion_retry_refuses_an_exact_reused_path_and_fresh_preview_can_count_it() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, parent) = roots(&wire, &session, &[TREE]);
    let completed = parent
        .child(b"tree")
        .unwrap()
        .child(b"nested")
        .unwrap()
        .child(b"file-\xfe")
        .unwrap();
    let retry = retry_after_completed_deletion(&plan, completed.clone());
    let cancel = AtomicBool::new(false);

    wire.nodes.lock().unwrap().remove(completed.as_bytes());
    wire.insert(
        b"/parent/tree/nested/file-\xfe.other",
        0o100644,
        Some(7),
        None,
    );
    Preview::capture_sftp(&retry, &session, &cancel)
        .await
        .unwrap();

    wire.insert(completed.as_bytes(), 0o100644, Some(7), None);
    let error = Preview::capture_sftp(&retry, &session, &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(
        error
            .detail
            .contains("Previously deleted SFTP path is present again")
    );
    assert!(error.detail.contains("/parent/tree/nested/file-%FE"));

    let (fresh, _) = roots(&wire, &session, &[TREE]);
    let preview = Preview::capture_sftp(&fresh, &session, &cancel)
        .await
        .unwrap();
    assert_eq!(preview.files, 3);
    test_sftp::finish(session, peer).await;
}

fn retry_after_completed_deletion(plan: &Plan, path: SftpPath) -> Plan {
    plan.retry(&crate::operations::Record {
        entries: vec![crate::operations::EntryResult {
            source: OperationPath::Sftp(path),
            destination: None,
            kind: crate::fs::EntryKind::File,
            outcome: Outcome::Completed,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: String::new(),
            recovery: None,
            trash: None,
        }],
    })
    .unwrap()
}
