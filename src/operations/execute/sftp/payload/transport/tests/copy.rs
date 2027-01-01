use super::*;
use crate::ssh::test_sftp::copy_peer::{self, CONTENT, FINAL, SOURCE};

#[tokio::test]
async fn denied_stage_reservation_never_opens_a_real_sftp_subsystem() {
    use crate::operations::execute::sftp::payload::tests::Job;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let (wire, _) = copy_peer::adapter_peer(copy_peer::State::default());
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(wire, opens.clone()).await;
    let destination = remote_path(&session, FINAL);
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::write(&source, CONTENT).unwrap();
    let source = crate::fs::inspect(&source);
    let mut result = crate::operations::execute::sftp::EntryResult::new(
        OperationPath::Local(source.local_path().clone()),
        EntryKind::File,
    );
    result.destination = Some(OperationPath::Sftp(destination.clone()));
    let mut reservations = 0;
    let mut job = Job::new(false, |event| {
        assert!(
            matches!(event, Event::ReserveDestination(OperationPath::Sftp(path))
            if path.as_bytes().starts_with(b"/parent/.tfm-stage-"))
        );
        reservations += 1;
        Decision::Skip
    });
    let mut transport = SessionTransport::single(&session);
    let error = upload::upload_leaf(
        &mut job,
        &mut transport,
        &source,
        &destination,
        None,
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(reservations, 1);
    assert_eq!(opens.load(Ordering::Relaxed), 0);
    assert!(result.recovery.is_none());
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn session_payload_adapter_stages_the_selected_remote_route() {
    for streamed in [false, true] {
        let (wire, state) = copy_peer::adapter_peer(copy_peer::State::default());
        let (session, peer) = test_sftp::connect(wire).await;
        let source = remote_path(&session, SOURCE);
        let destination = remote_path(&session, FINAL);
        let cancel = AtomicBool::new(false);
        let mut transport = SessionTransport::single(&session);
        let stage = destination
            .raw_sibling(&transport.stage_path(&destination).unwrap())
            .unwrap();
        let staged = Box::pin(transport.stage_remote(
            &source,
            &copy_peer::source_attrs(CONTENT.len() as u64),
            (&destination, &stage),
            SftpStageOptions {
                checksum: true,
                ..Default::default()
            },
            streamed,
            (&cancel, None),
        ))
        .await
        .unwrap();
        assert!(UploadStage::verification(&staged).checksum_verified);
        assert!(UploadStage::approves(&staged, None));
        assert_eq!(
            UploadStage::attributes(&staged).size,
            Some(CONTENT.len() as u64)
        );
        assert_eq!(staged.path(), stage.as_bytes());
        {
            let state = state.lock().unwrap();
            assert_eq!(state.bytes, CONTENT);
            assert_eq!(state.copies.len(), usize::from(!streamed));
            assert_eq!(state.writes > 0, streamed);
        }
        test_sftp::finish(session, peer).await;
    }
}

#[tokio::test]
async fn session_worker_downloads_and_uploads_exact_bytes() {
    download_regular_file(copy_peer::Fault::None, Outcome::Completed).await;
    download_regular_file(copy_peer::Fault::ReadDenied, Outcome::Failed).await;
    upload_regular_file().await;
}

async fn upload_regular_file() {
    use crate::operations::execute::sftp::execute_with_transport;
    use crate::operations::{Operation, Options, Plan, SftpRoute, backend::SftpPlan};

    let (wire, state) = copy_peer::adapter_peer(copy_peer::State::default());
    let (session, peer) = test_sftp::connect(wire).await;
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("empty-file");
    std::fs::write(&source, CONTENT).unwrap();
    let mut plan = Plan::paths(
        Operation::Copy,
        vec![source.clone()],
        Some(local.path().into()),
    )
    .unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: remote_path(&session, copy_peer::EMPTY_FILE).parent(),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |_| Decision::Replace,
    )
    .await;
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    assert_eq!(record.entries[0].bytes, CONTENT.len() as u64);
    {
        let state = state.lock().unwrap();
        assert!(state.published);
        assert_eq!(state.bytes, CONTENT);
    }
    assert_eq!(std::fs::read(source).unwrap(), CONTENT);
    test_sftp::finish(session, peer).await;
}

fn download_plan(session: &Session, parent: &Path) -> crate::operations::Plan {
    use crate::operations::{
        Operation, Options, Plan, SftpRoute, backend::SftpPlan, execute::sftp::Item,
    };

    let source = remote_path(session, SOURCE);
    let mut plan = Plan::mkdir(parent.into());
    plan.operation = Operation::Copy;
    plan.incoming_name = Some("downloaded".into());
    plan.sftp = Some(SftpPlan {
        source: source.parent(),
        destination: None,
        route: SftpRoute::Download,
        options: Options::default(),
    });
    plan.operands
        .push(Item::remote(&source, copy_peer::source_attrs(CONTENT.len() as u64)).entry);
    plan
}

async fn download_regular_file(fault: copy_peer::Fault, outcome: Outcome) {
    use crate::operations::{Options, execute::sftp::execute_with_transport};

    let mut state = copy_peer::State::default();
    state.fault = fault;
    let (wire, _) = copy_peer::adapter_peer(state);
    let (session, peer) = test_sftp::connect(wire).await;
    let local = tempfile::tempdir().unwrap();
    let plan = download_plan(&session, local.path());
    let record = Box::pin(execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |_| Decision::Replace,
    ))
    .await;
    assert_eq!(record.entries[0].outcome, outcome, "{record:?}");
    if outcome == Outcome::Completed {
        assert_eq!(
            std::fs::read(local.path().join("downloaded")).unwrap(),
            CONTENT
        );
    } else {
        assert!(std::fs::read_dir(local.path()).unwrap().next().is_none());
    }
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn relay_adapter_uses_both_sessions_for_regular_file_verification() {
    let (reader, reader_evidence) = copy_peer::adapter_peer(copy_peer::State::default());
    let (writer, writer_evidence) = copy_peer::adapter_peer(copy_peer::State::default());
    let (source, source_peer) = test_sftp::connect(reader).await;
    let (destination, destination_peer) = test_sftp::connect_at(writer, "fixture@other").await;
    let from = remote_path(&source, SOURCE);
    let to = remote_path(&destination, FINAL);
    let mut transport = SessionTransport {
        endpoints: Endpoints {
            source: &source,
            destination: Some((&destination, &to)),
        },
        scope: None,
    };
    let owned = to.raw_sibling(&transport.stage_path(&to).unwrap()).unwrap();
    let stage = Box::pin(transport.stage_remote(
        &from,
        &copy_peer::source_attrs(CONTENT.len() as u64),
        (&to, &owned),
        SftpStageOptions {
            checksum: true,
            ..Default::default()
        },
        true,
        (&AtomicBool::new(false), None),
    ))
    .await
    .unwrap();

    assert!(UploadStage::verification(&stage).checksum_verified);
    assert!(reader_evidence.lock().unwrap().bytes.is_empty());
    assert_eq!(writer_evidence.lock().unwrap().bytes, CONTENT);
    test_sftp::finish(source, source_peer).await;
    test_sftp::finish(destination, destination_peer).await;
}

#[tokio::test]
async fn abandoned_download_stage_survives_parent_replacement_and_inspection() {
    use crate::operations::{
        Operation, Options, execute::sftp::execute_with_transport, staging::AFTER_STAGE_DIRECTORY,
    };
    use std::fs;

    let (wire, state) = copy_peer::adapter_peer(copy_peer::State::default());
    let (session, peer) = test_sftp::connect(wire).await;
    let local = tempfile::tempdir().unwrap();
    let parent = local.path().join("target");
    fs::create_dir(&parent).unwrap();
    fs::write(parent.join("downloaded"), b"previous").unwrap();
    let mut plan = download_plan(&session, &parent);
    plan.operation = Operation::Move;
    AFTER_STAGE_DIRECTORY.set(Some(|stage| {
        let parent = stage.parent().unwrap();
        fs::rename(parent, parent.with_file_name("moved")).unwrap();
        fs::create_dir(parent).unwrap();
        fs::write(parent.join("downloaded"), b"replacement").unwrap();
        fs::create_dir(stage).unwrap();
    }));
    let cancel = AtomicBool::new(false);
    let record = Box::pin(execute_with_transport(
        &plan,
        Options::default(),
        &cancel,
        &session,
        |_| Decision::Replace,
    ))
    .await;
    assert!(!state.lock().unwrap().source_removed);
    test_sftp::finish(session, peer).await;
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::OutcomeUnknown, "{record:?}");
    assert!(!entry.destination_committed && entry.bytes == 0);
    assert!(record.retains_operands() && plan.retry(&record).is_err());
    assert!(record.reconcilable(), "{}", entry.detail);
    let mut record = crate::operations::reconcile(&plan, record, &cancel);
    crate::operations::recovery::inspect_sftp(&mut record, &[], &cancel).await;
    let entry = &record.entries[0];
    assert!(entry.inspection.as_ref().unwrap().stage.is_some());
    assert!(record.unresolved() && record.retains_operands());
    let stage = entry.recovery.as_ref().unwrap().staging_path().unwrap();
    assert_eq!(stage.parent(), Some(parent.as_path()));
    let moved = local.path().join("moved");
    assert!(stage.is_dir() && moved.join(stage.file_name().unwrap()).is_dir());
    assert_eq!(fs::read(parent.join("downloaded")).unwrap(), b"replacement");
    assert_eq!(fs::read(moved.join("downloaded")).unwrap(), b"previous");
}
