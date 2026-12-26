use super::*;
use crate::{
    operations::{
        Preview,
        backend::SftpPlan,
        preview::TrashPreparation,
        trash::{
            Receipt,
            qualification::tests::{connect_fixture, exec_reply, fixture},
        },
    },
    ssh::{SftpTrashFailure, SftpTrashPhase, test_sftp},
};
use russh_sftp::protocol::StatusCode;

#[tokio::test]
async fn trash_worker_records_the_exact_pair_and_approved_inventory() {
    let plan = approved_file_trash().await;
    let (remote, source, payload, metadata) = worker_fixture(&plan);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Completed]);
    let receipt = record.entries[0].trash.as_ref().unwrap();
    assert!(matches!(&receipt.receipt, Receipt::Sftp { path, info }
        if path == &payload && info == &metadata));
    assert_eq!(
        (receipt.validated_files, receipt.validated_directories),
        (1, 0)
    );
    assert!(!remote.contains(source.as_bytes()));
    assert!(remote.contains(payload.as_bytes()));
    assert!(remote.removals.borrow().is_empty());
    assert!(record.entries[0].recovery.is_none());
}

#[tokio::test]
async fn trash_worker_checks_the_fresh_source_before_any_publication() {
    let plan = approved_file_trash().await;
    let (remote, source, payload, _) = worker_fixture(&plan);
    let mut changed = remote.entries.borrow()[source.as_bytes()].clone();
    changed.mtime = Some(changed.mtime.unwrap_or_default() + 1);
    remote.put(source.as_bytes(), changed);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;

    assert_eq!(outcomes(&record), [Outcome::Changed]);
    assert!(record.entries[0].trash.is_none());
    assert!(remote.contains(source.as_bytes()));
    assert!(!remote.contains(payload.as_bytes()));
    assert!(remote.removals.borrow().is_empty());
}

#[tokio::test]
async fn trash_worker_keeps_raw_dangling_link_target_in_the_payload() {
    let (session, peer) = connect_fixture().await;
    let plan = trash_plan(&session, b"/dev/shm", b"link-\xff").await;
    test_sftp::finish(session, peer).await;

    let (remote, source, payload, _) = worker_fixture(&plan);
    let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
    assert_eq!(outcomes(&record), [Outcome::Completed]);
    assert_eq!(record.entries[0].kind, EntryKind::Link);
    assert_eq!(record.entries[0].bytes, 0);
    assert!(!remote.contains(source.as_bytes()));
    let links = remote.links.borrow();
    assert!(!links.contains_key(source.as_bytes()));
    assert_eq!(links[payload.as_bytes()].as_bytes(), b"../missing-\xfe");
}

#[tokio::test]
async fn trash_worker_keeps_metadata_evidence_without_reporting_an_unverified_receipt() {
    let plan = approved_file_trash().await;
    for uncertain in [false, true] {
        let (remote, source, payload, metadata) = worker_fixture(&plan);
        let error = if uncertain {
            SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Rename,
                error: io::ErrorKind::ConnectionReset.into(),
            }
        } else {
            SftpMutation::Failed(io::ErrorKind::PermissionDenied.into())
        };
        remote.trash_failure.replace(Some(SftpTrashFailure {
            receipt: Default::default(),
            error,
            phase: SftpTrashPhase::Rename,
            writer: SftpWriterState::Closed,
            acknowledged_bytes: 37,
            metadata_may_remain: true,
        }));
        let record = run(&plan, &remote, &AtomicBool::new(false), no_conflict).await;
        assert_eq!(
            outcomes(&record),
            [if uncertain {
                Outcome::OutcomeUnknown
            } else {
                Outcome::Failed
            }]
        );
        let entry = &record.entries[0];
        assert!(entry.trash.is_none());
        assert_eq!(
            entry.destination,
            Some(OperationPath::Sftp(payload.clone()))
        );
        let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
            panic!("missing Trash recovery evidence");
        };
        assert_eq!(evidence.stage, Some(OperationPath::Sftp(metadata)));
        assert_eq!(evidence.phase, SftpRecoveryPhase::TrashRename);
        assert_eq!(
            evidence.last_acknowledged,
            Some(SftpRecoveryPhase::TrashMetadata)
        );
        assert_eq!(evidence.acknowledged_bytes, 37);
        assert!(remote.contains(source.as_bytes()));
        assert!(!remote.contains(payload.as_bytes()));
        assert!(remote.removals.borrow().is_empty());
    }
}

#[tokio::test]
async fn trash_worker_records_private_setup_failure_and_stops_before_rename() {
    for (status, expected) in [
        (StatusCode::PermissionDenied, Outcome::Failed),
        (StatusCode::ConnectionLost, Outcome::OutcomeUnknown),
        (StatusCode::Ok, Outcome::Failed),
    ] {
        let wire = fixture().with_setup(status, StatusCode::PermissionDenied);
        let (session, peer) = test_sftp::connect_with_exec(wire.clone(), exec_reply()).await;
        let plan = file_trash_plan(&session).await;
        let (source, missing, metadata) = planned_setup(&plan);
        assert!(wire.mutation_requests().is_empty());

        let record = execute_with_transport(
            &plan,
            Options::default(),
            &AtomicBool::new(false),
            &session,
            no_conflict,
        )
        .await;
        assert_eq!(outcomes(&record), [expected]);
        assert!(record.entries[0].trash.is_none());
        assert_eq!(
            session.lstat_sftp(source.as_bytes()).await.unwrap().size,
            Some(7)
        );

        let requests = wire.mutation_requests();
        assert_eq!(
            requests.first(),
            Some(&("mkdir", missing[0].as_bytes().to_vec()))
        );
        if status == StatusCode::Ok {
            assert_eq!(requests.len(), missing.len() + 1);
            assert_eq!(
                requests.last(),
                Some(&("metadata open", metadata.as_bytes().to_vec()))
            );
        } else {
            assert_eq!(requests.len(), 1);
        }
        assert_setup_evidence(&record.entries[0], expected, &missing[0]);
        test_sftp::finish(session, peer).await;
    }
}

fn planned_setup(plan: &Plan) -> (SftpPath, Vec<SftpPath>, SftpPath) {
    let Some(OperationPath::Sftp(source)) = plan.operation_source(&plan.operands[0]).ok() else {
        panic!("expected remote source");
    };
    let approved = plan.preview.as_ref().unwrap().sftp_trash(&source).unwrap();
    (
        source,
        approved.store.missing.clone(),
        approved.info.clone(),
    )
}

fn assert_setup_evidence(entry: &EntryResult, expected: Outcome, directory: &SftpPath) {
    if expected == Outcome::OutcomeUnknown {
        let Some(Recovery::Sftp(evidence)) = &entry.recovery else {
            panic!("missing unacknowledged setup evidence");
        };
        assert_eq!(evidence.stage, Some(OperationPath::Sftp(directory.clone())));
        assert_eq!(evidence.phase, SftpRecoveryPhase::TrashStore);
        assert_eq!(evidence.last_acknowledged, None);
    } else {
        assert!(entry.recovery.is_none());
    }
}

fn worker_fixture(plan: &Plan) -> (Remote, SftpPath, SftpPath, SftpPath) {
    let OperationPath::Sftp(source) = plan.operation_source(&plan.operands[0]).unwrap() else {
        panic!("expected remote source");
    };
    let preview = plan.preview.as_ref().unwrap();
    let approved = preview.sftp_trash(&source).unwrap();
    let entry = preview.sftp_entries(&source).unwrap().last().unwrap();
    let remote = Remote::default();
    remote.put(source.as_bytes(), entry.attributes.clone());
    if let Some(target) = &entry.link_target {
        remote
            .links
            .borrow_mut()
            .insert(source.as_bytes().into(), target.clone());
    }
    let mut ancestor = source.parent();
    while let Some(path) = ancestor {
        remote.directory(path.as_bytes());
        ancestor = path.parent();
    }
    (
        remote,
        source,
        approved.payload.clone(),
        approved.info.clone(),
    )
}

async fn approved_file_trash() -> Plan {
    let (session, peer) = connect_fixture().await;
    let plan = file_trash_plan(&session).await;
    test_sftp::finish(session, peer).await;
    plan
}

async fn file_trash_plan(session: &Session) -> Plan {
    trash_plan(session, b"/home/u", b"source-\xff").await
}

async fn trash_plan(session: &Session, parent: &[u8], name: &[u8]) -> Plan {
    let root = SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        parent,
    )
    .unwrap();
    let source = root.child(name).unwrap();
    let attrs = session.lstat_sftp(source.as_bytes()).await.unwrap();
    let mut plan = Plan::mkdir("unused".into());
    plan.destination = None;
    plan.operation = Operation::Trash;
    plan.sftp = Some(SftpPlan {
        source: Some(root),
        destination: None,
        route: SftpRoute::Standalone,
        options: Options::default(),
    });
    plan.operands.push(Item::remote(&source, attrs).entry);
    let TrashPreparation::Ready(preview) =
        Preview::capture_sftp_trash(&plan, session, &AtomicBool::new(false))
            .await
            .unwrap()
    else {
        panic!("fixture should qualify for Trash");
    };
    plan.preview = Some(preview);
    plan
}
