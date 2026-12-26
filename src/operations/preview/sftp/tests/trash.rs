use super::*;

#[tokio::test]
async fn trash_inventory_remains_read_only_and_requires_unchanged_root() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (mut plan, parent) = roots(&wire, &session, &[TREE]);
    plan.operation = Operation::Trash;
    let root = parent.child(b"tree").unwrap();
    let cancel = AtomicBool::new(false);

    let inventory = Preview::capture_remote_inventory(&plan, &session, &cancel)
        .await
        .unwrap();
    let entries = inventory.sftp_entries(&root).unwrap();
    assert_eq!(entries.last().unwrap().path, root);
    assert!(inventory.sftp_trash(&root).is_none());
    assert!(plan.validate_sftp_trash_preview().is_err());
    plan.preview = Some(inventory);
    assert!(plan.validate_sftp_trash_preview().is_err());

    wire.insert(TREE, 0o40700, Some(0), None);
    let error = match Preview::capture_sftp_trash(&plan, &session, &cancel).await {
        Err(error) => error,
        Ok(_) => panic!("changed source unexpectedly produced a Trash preview"),
    };
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(error.detail, "Approved SFTP source changed before preview");
    test_sftp::finish(session, peer).await;
}

async fn home_trash_plan(session: &Session, names: &[&[u8]]) -> (Plan, SftpPath) {
    let parent = SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        b"/home/u",
    )
    .unwrap();
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Trash;
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: Some(parent.clone()),
        destination: None,
        route: SftpRoute::Standalone,
        options: Default::default(),
    });
    for name in names {
        let root = parent.child(name).unwrap();
        let attrs = session.lstat_sftp(root.as_bytes()).await.unwrap();
        plan.operands.push(Entry::from_sftp_metadata(
            root.as_bytes().into(),
            (*name).into(),
            attrs,
            0,
        ));
    }
    (plan, parent)
}

async fn qualified(plan: &Plan, session: &Session) -> Preview {
    match Preview::capture_sftp_trash(plan, session, &AtomicBool::new(false))
        .await
        .unwrap()
    {
        TrashPreparation::Ready(preview) => preview,
        TrashPreparation::Unavailable(reason) => panic!("Trash unexpectedly unavailable: {reason}"),
    }
}

#[tokio::test]
async fn trash_preview_distinguishes_unavailable_discovery_from_a_failed_read() {
    use crate::operations::trash::qualification::tests::{exec_reply, fixture};
    use russh_sftp::protocol::StatusCode;

    let wire = fixture();
    let (session, peer) = test_sftp::connect_with_exec(wire.clone(), exec_reply()).await;
    let (mut plan, _) = home_trash_plan(&session, &[b"source-\xff"]).await;
    let stop = AtomicBool::new(false);
    wire.fail_proc_reads(StatusCode::PermissionDenied);
    assert!(matches!(
        Preview::capture_sftp_trash(&plan, &session, &stop).await,
        Ok(TrashPreparation::Unavailable(reason)) if reason.contains("mount view")
    ));
    wire.fail_proc_reads(StatusCode::Failure);
    assert!(matches!(
        Preview::capture_sftp_trash(&plan, &session, &stop).await,
        Err(error) if error.outcome == Outcome::Failed
    ));
    plan.operation = Operation::Delete;
    assert!(matches!(
        Preview::capture_sftp_trash(&plan, &session, &stop).await,
        Err(error) if error.detail.contains("requires a Trash plan")
    ));
    assert!(wire.mutation_requests().is_empty());
    test_sftp::finish(session, peer).await;
}

fn assert_trash_conflicts(plan: &Plan, paths: &[(&SftpPath, bool)]) {
    use crate::operations::{Coordinator, OperationPath};

    let local = tempfile::tempdir().unwrap();
    let unrelated = Plan::mkdir(local.path().join("unrelated"));
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, plan).unwrap());
    for (path, conflicts) in paths {
        assert!(coordinator.acquire(2, &unrelated).unwrap());
        assert_eq!(
            coordinator
                .reserve_destination(2, OperationPath::Sftp((*path).clone()))
                .unwrap(),
            !conflicts,
            "unexpected write conflict for {path:?}"
        );
        coordinator.release(2);
    }
}

#[tokio::test]
async fn batch_freezes_two_pairs_and_claims_only_required_setup() {
    use crate::operations::trash::qualification::tests::{exec_reply, fixture};
    use std::sync::atomic::AtomicUsize;

    let wire = fixture();
    wire.file(b"/home/u/source-\xff", 4);
    wire.file(b"/home/u/source-2", 9);
    let exec_count = Arc::new(AtomicUsize::new(0));
    let (session, peer) =
        test_sftp::connect_with_exec(wire.clone(), exec_reply().counted(exec_count.clone())).await;
    let first = b"source-\xff";
    let second = b"source-2";
    let (mut plan, home) = home_trash_plan(&session, &[first, second]).await;
    let source = home.child(first).unwrap();
    let other_source = home.child(second).unwrap();
    let preview = qualified(&plan, &session).await;
    assert_eq!(exec_count.load(Ordering::Relaxed), 1);
    assert_eq!(wire.mount_reads(), 1);
    assert_eq!(preview.files, 2);
    assert_eq!(preview.bytes, 13);
    assert_eq!(preview.sftp_entries(&source).unwrap().len(), 1);
    let pair = preview.sftp_trash(&source).unwrap().clone();
    let other_pair = preview.sftp_trash(&other_source).unwrap();
    assert_eq!(pair.source, source);
    assert_eq!(other_pair.source, other_source);
    assert_ne!(pair.payload, other_pair.payload);
    assert_ne!(pair.info, other_pair.info);
    let neighbor = pair.store.files.child(b"unrelated-payload").unwrap();
    assert!(!pair.store.missing.is_empty());

    assert_trash_conflicts(
        &plan,
        &[(&source, true), (&pair.payload, false), (&neighbor, false)],
    );
    plan.preview = Some(preview);
    plan.validate_sftp_trash_preview().unwrap();
    assert_trash_conflicts(
        &plan,
        &[(&pair.payload, true), (&pair.info, true), (&neighbor, true)],
    );

    wire.setup(&pair.store);
    let preview = qualified(&plan, &session).await;
    assert_eq!(exec_count.load(Ordering::Relaxed), 2);
    assert_eq!(wire.mount_reads(), 2);
    assert_established_trash_claims(plan, preview, &source, &neighbor);
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn ten_remote_roots_share_one_preview_mount_discovery() {
    use crate::operations::trash::qualification::tests::{exec_reply, fixture};

    let wire = fixture();
    let names: Vec<_> = (0..10).map(|index| format!("source-{index}")).collect();
    for (index, name) in names.iter().enumerate() {
        wire.file(format!("/home/u/{name}").as_bytes(), index as u64);
    }
    let (session, peer) = test_sftp::connect_with_exec(wire.clone(), exec_reply()).await;
    let names: Vec<_> = names.iter().map(|name| name.as_bytes()).collect();
    let (plan, home) = home_trash_plan(&session, &names).await;
    let preview = qualified(&plan, &session).await;
    assert_eq!(wire.mount_reads(), 1);
    assert_eq!((preview.files, preview.bytes), (10, 45));
    for name in names {
        let root = home.child(name).unwrap();
        let pair = preview.sftp_trash(&root).unwrap();
        assert_eq!(pair.source, root);
        assert_eq!(pair.store.root.as_bytes(), b"/home/u/.local/share/Trash");
    }
    assert!(wire.mutation_requests().is_empty());
    test_sftp::finish(session, peer).await;
}

fn assert_established_trash_claims(
    mut plan: Plan,
    preview: Preview,
    source: &SftpPath,
    neighbor: &SftpPath,
) {
    plan.preview = Some(preview);
    let established = plan.preview.as_ref().unwrap().sftp_trash(source).unwrap();
    assert!(established.store.missing.is_empty());
    for directory in [&established.store.files, &established.store.info] {
        assert!(plan.affects_sftp_directory(directory));
    }
    assert_trash_conflicts(
        &plan,
        &[
            (&established.payload, true),
            (&established.info, true),
            (neighbor, false),
        ],
    );
}

#[tokio::test]
async fn exec_denial_reports_unavailability_without_a_trash_preview() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (mut plan, _) = roots(&wire, &session, &[TREE]);
    plan.operation = Operation::Trash;
    let result = Preview::capture_sftp_trash(&plan, &session, &AtomicBool::new(false))
        .await
        .unwrap();
    let TrashPreparation::Unavailable(reason) = result else {
        panic!("denied exec unexpectedly qualified Trash");
    };
    assert!(reason.contains("discovery"), "{reason}");
    assert_eq!(wire.requests.lock().unwrap().directories, 0);
    test_sftp::finish(session, peer).await;
}
