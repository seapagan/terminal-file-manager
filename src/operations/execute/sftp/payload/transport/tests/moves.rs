use super::*;
use crate::{
    operations::{
        Operation, Options, Plan, Record, SftpRecoveryPhase, SftpRoute,
        backend::SftpPlan,
        execute::sftp::{Item, directories::LOSE_NATIVE_REMOVE_REPLY, execute_with_pair},
    },
    ssh::{
        SftpRequest, SftpRequestIssue, SftpWriterState,
        test_sftp::copy_peer::{self, CONTENT, EMPTY_FILE, SOURCE},
    },
};
use russh_sftp::protocol::StatusCode;

#[tokio::test]
async fn native_source_move_retains_stage_when_removal_acknowledgement_is_lost() {
    verify_native_move(true, StatusCode::ConnectionLost).await;
}

#[tokio::test]
async fn native_source_move_completes_when_only_stage_cleanup_is_unconfirmed() {
    verify_native_move(false, StatusCode::ConnectionLost).await;
}

#[tokio::test]
async fn denied_stage_cleanup_allows_the_next_move_to_start() {
    verify_native_move(false, StatusCode::PermissionDenied).await;
}

async fn verify_native_move(lose_reply: bool, cleanup: StatusCode) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("empty-file");
    let later = root.path().join("destination");
    std::fs::write(&later, b"second").unwrap();
    std::fs::write(&path, CONTENT).unwrap();
    let (destination, peer) =
        test_sftp::connect_at(retained_stage_peer(cleanup), "fixture@destination").await;
    let mut plan = Plan::paths(
        Operation::Move,
        vec![path.clone(), later.clone()],
        Some(root.path().into()),
    )
    .unwrap();
    plan.destination = None;
    plan.sftp = Some(destination_route(&destination, SftpRoute::Upload, None));
    LOSE_NATIVE_REMOVE_REPLY.set(lose_reply.then(|| path.clone()));

    let reservations = if cleanup == StatusCode::ConnectionLost {
        1
    } else {
        2
    };
    let (record, stage) = run_move(&plan, &destination, None, reservations).await;
    assert!(LOSE_NATIVE_REMOVE_REPLY.take().is_none(), "{record:?}");
    assert!(!path.exists(), "{record:?}");
    assert_published_with_stage(&record, &stage, &destination, cleanup).await;
    assert_second_move(&record, &later, cleanup);
    let resolved = if lose_reply {
        assert_unknown_removal(&record);
        let entry = &record.entries[0];
        let native = entry.recovery.as_ref().and_then(Recovery::native).unwrap();
        assert_eq!(native.source.as_ref().unwrap().local_path(), &path);
        assert!(
            entry
                .detail
                .contains("fixture lost native removal acknowledgement"),
            "{record:?}"
        );
        crate::operations::reconcile(&plan, record, &AtomicBool::new(false))
    } else {
        record
    };
    assert_resolved_move(&resolved, &stage);
    assert!(!path.exists(), "{resolved:?}");
    test_sftp::finish(destination, peer).await;
}

fn assert_second_move(record: &Record, later: &Path, cleanup: StatusCode) {
    assert_eq!(std::fs::read(later).unwrap(), b"second");
    let second = &record.entries[1];
    assert_eq!(second.outcome, Outcome::Failed, "{second:?}");
    assert!(!second.destination_committed && second.recovery.is_none());
    if cleanup == StatusCode::ConnectionLost {
        assert!(
            second.detail.contains("Remaining entries paused"),
            "{second:?}"
        );
        assert!(second.destination.is_none());
    } else {
        assert_eq!(second.detail, "SFTP stage open failed: Permission denied");
    }
}

#[tokio::test]
async fn relay_move_retains_stage_when_remote_source_removal_reply_is_lost() {
    let mut state = copy_peer::State::default();
    state.lose_source_remove_reply = true;
    let (wire, source_state) = copy_peer::adapter_peer(state);
    let (source, source_peer) = test_sftp::connect(wire).await;
    let (destination, peer) = test_sftp::connect_at(
        retained_stage_peer(StatusCode::ConnectionLost),
        "fixture@destination",
    )
    .await;
    let path = remote_path(&source, SOURCE);
    let mut plan = Plan::mkdir(std::path::PathBuf::new());
    plan.operation = Operation::Move;
    plan.incoming_name = Some("empty-file".into());
    plan.destination = None;
    plan.sftp = Some(destination_route(
        &destination,
        SftpRoute::Relay,
        path.parent(),
    ));
    plan.operands
        .push(Item::remote(&path, copy_peer::source_attrs(CONTENT.len() as u64)).entry);

    let (mut record, stage) = run_move(&plan, &source, Some(&destination), 1).await;
    assert!(source_state.lock().unwrap().source_removed, "{record:?}");
    assert_published_with_stage(&record, &stage, &destination, StatusCode::ConnectionLost).await;
    crate::operations::recovery::inspect_sftp(&mut record, &[], &AtomicBool::new(false)).await;
    assert_unknown_removal(&record);
    let entry = &record.entries[0];
    assert_eq!(entry.source, OperationPath::Sftp(path));
    let removal = entry.recovery.as_ref().and_then(Recovery::sftp).unwrap();
    assert_eq!(removal.phase, SftpRecoveryPhase::SourceRemoval);
    assert_eq!(
        removal.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert_eq!(
        removal.receipt.issues,
        [(SftpRequest::Remove, SftpRequestIssue::Unresolved)]
    );
    assert!(entry.detail.contains("SFTP REMOVE may have executed"));
    test_sftp::finish(source, source_peer).await;
    test_sftp::finish(destination, peer).await;
}

fn retained_stage_peer(
    error: StatusCode,
) -> impl russh_sftp::server::Handler + Clone + Send + 'static {
    let mut state = copy_peer::State::default();
    state.stage_remove_error = Some(error);
    copy_peer::adapter_peer(state).0
}

fn destination_route(session: &Session, route: SftpRoute, source: Option<SftpPath>) -> SftpPlan {
    SftpPlan {
        source,
        destination: remote_path(session, EMPTY_FILE).parent(),
        route,
        options: Options::default(),
    }
}

async fn run_move(
    plan: &Plan,
    source: &Session,
    destination: Option<&Session>,
    expected_reservations: usize,
) -> (Record, SftpPath) {
    let mut stages = Vec::new();
    let record = Box::pin(execute_with_pair(
        plan,
        Options::default(),
        &AtomicBool::new(false),
        source,
        destination,
        |event| {
            match event {
                Event::ReserveStages { first: path, .. }
                | Event::ReserveDestination(OperationPath::Sftp(path))
                    if path.as_bytes().starts_with(b"/parent/.tfm-stage-") =>
                {
                    stages.push(path);
                }
                Event::Conflict { .. } => panic!("fixture destination is initially absent"),
                _ => {}
            }
            Decision::Replace
        },
    ))
    .await;
    assert_eq!(stages.len(), expected_reservations, "{record:?}");
    (record, stages.remove(0))
}

async fn assert_published_with_stage(
    record: &Record,
    stage: &SftpPath,
    destination: &Session,
    error: StatusCode,
) {
    let entry = &record.entries[0];
    assert!(entry.destination_committed, "{record:?}");
    for name in [EMPTY_FILE, stage.as_bytes()] {
        assert_eq!(
            destination.lstat_sftp(name).await.unwrap().size,
            Some(CONTENT.len() as u64)
        );
    }
    let cleanup = entry
        .recovery
        .as_ref()
        .and_then(Recovery::sftp_stage)
        .unwrap();
    assert_eq!(cleanup.stage, Some(OperationPath::Sftp(stage.clone())));
    assert_eq!(cleanup.phase, SftpRecoveryPhase::StageCleanup);
    assert_eq!(
        cleanup.last_acknowledged,
        Some(SftpRecoveryPhase::Publication)
    );
    assert_eq!(cleanup.writer, SftpWriterState::Closed);
    if error == StatusCode::ConnectionLost {
        assert_eq!(
            cleanup.receipt.issues,
            [(SftpRequest::StageRemove, SftpRequestIssue::Unresolved)]
        );
    } else {
        assert!(cleanup.receipt.issues.is_empty());
    }
    assert!(entry.detail.contains(&error.to_string()), "{entry:?}");
    assert!(entry.detail.contains("stage cleanup"));
}

fn assert_unknown_removal(record: &Record) {
    assert_eq!(
        record.entries[0].outcome,
        Outcome::OutcomeUnknown,
        "{record:?}"
    );
    assert!(record.retains_operands(), "{record:?}");
    assert!(record.reconcilable(), "{record:?}");
}

fn assert_resolved_move(record: &Record, stage: &SftpPath) {
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    assert!(!record.retains_operands(), "{record:?}");
    assert_eq!(
        record.retained_sftp_stages().collect::<Vec<_>>(),
        [stage],
        "{record:?}"
    );
    assert!(record.reconcilable(), "{record:?}");
}
