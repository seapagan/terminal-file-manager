use super::*;

#[test]
fn quarantined_claims_wait_for_capacity_before_resuming() {
    let root = tempfile::tempdir().unwrap();
    let first = upload(root.path(), "first");
    let second = upload(root.path(), "second");
    let mut coordinator = Coordinator::with_concurrency(std::num::NonZeroUsize::MIN);

    assert!(coordinator.acquire(1, &first).unwrap());
    coordinator.quarantine(1);
    assert!(!coordinator.acquire(2, &first).unwrap());
    assert!(coordinator.acquire(2, &second).unwrap());
    assert!(!coordinator.resume(1).unwrap());
    assert_eq!(coordinator.active(), 1);
    coordinator.release(2);

    assert!(coordinator.resume(1).unwrap());
    assert!(!coordinator.acquire(2, &second).unwrap());
    coordinator.release(1);
    assert_eq!(
        coordinator.resume(1).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(coordinator.acquire(2, &first).unwrap());
}

fn upload(root: &Path, name: &str) -> Plan {
    let source = root.join(name);
    std::fs::write(&source, b"owned").unwrap();
    let mut plan = Plan::paths(Operation::Copy, vec![source], Some(root.into())).unwrap();
    sftp_target(&mut plan, "person@host", 4, b"/target");
    plan
}

#[test]
fn private_sibling_claim_is_conflict_checked_and_retained_on_quarantine() {
    let root = tempfile::tempdir().unwrap();
    let ordinary = upload(root.path(), "ordinary");
    let contender = upload(root.path(), "private-stage");
    let private = contender
        .operation_paths(&contender.operands[0])
        .unwrap()
        .1
        .unwrap();
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, &ordinary).unwrap());
    assert!(coordinator.acquire(2, &contender).unwrap());
    assert!(!coordinator.reserve_destination(1, private.clone()).unwrap());
    coordinator.release(2);
    assert!(coordinator.reserve_destination(1, private).unwrap());
    assert_eq!(coordinator.active(), 1);
    assert!(!coordinator.acquire(2, &contender).unwrap());
    coordinator.quarantine(1);
    assert_eq!(coordinator.active(), 0);
    assert!(!coordinator.acquire(2, &contender).unwrap());
    coordinator.release(1);
    assert!(coordinator.acquire(2, &contender).unwrap());
}

#[test]
fn abandoned_sftp_stage_retains_only_its_exact_claim() {
    use crate::operations::{
        EntryResult, OperationPath, Outcome, Record, Recovery, SftpRecovery, SftpRecoveryPhase,
    };
    use crate::ssh::SftpWriterState;

    let root = tempfile::tempdir().unwrap();
    let ordinary = upload(root.path(), "ordinary");
    let stage_job = upload(root.path(), "private-stage");
    let stage = stage_job
        .operation_target(&stage_job.operands[0])
        .unwrap()
        .unwrap();
    let source = OperationPath::Local(ordinary.operands[0].local_path().clone());
    let record = Record {
        entries: vec![EntryResult {
            source,
            destination: ordinary.operation_target(&ordinary.operands[0]).unwrap(),
            kind: crate::fs::EntryKind::File,
            outcome: Outcome::Failed,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: String::new(),
            recovery: Some(Recovery::Sftp(Box::new(SftpRecovery {
                receipt: Default::default(),
                stage: Some(stage.clone()),
                phase: SftpRecoveryPhase::StageClose,
                last_acknowledged: Some(SftpRecoveryPhase::StageCreation),
                writer: SftpWriterState::CloseUnconfirmed,
                acknowledged_bytes: 0,
            }))),
            trash: None,
        }],
    };
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, &ordinary).unwrap());
    assert!(coordinator.reserve_destination(1, stage).unwrap());
    assert!(!record.retains_operands());
    coordinator.retain_sftp_stages(1, &record);
    assert!(!coordinator.acquire(2, &stage_job).unwrap());
    assert!(coordinator.acquire(3, &ordinary).unwrap());
    assert!(ordinary.retry(&record).is_ok());
}

#[test]
fn active_claims_cannot_be_acquired_or_resumed_twice() {
    let root = tempfile::tempdir().unwrap();
    let first = upload(root.path(), "first");
    let second = upload(root.path(), "second");
    let mut coordinator = Coordinator::default();

    assert!(coordinator.acquire(1, &first).unwrap());
    let duplicate = coordinator.acquire(1, &second).unwrap_err();
    assert_eq!(duplicate.to_string(), "Job already holds claims");
    let resumed_active = coordinator.resume(1).unwrap_err();
    assert_eq!(resumed_active.to_string(), "Job is still active");
    coordinator.quarantine(1);
    assert!(coordinator.acquire(2, &second).unwrap());
    assert!(!coordinator.acquire(3, &first).unwrap());
    assert!(coordinator.resume(1).unwrap());
    assert_eq!(coordinator.active(), 2);
}

fn download(destination: &Path) -> Plan {
    let mut plan = Plan::mkdir(destination.to_owned());
    sftp_target(&mut plan, "person@host", 4, b"/source");
    let route = plan.sftp.as_mut().unwrap();
    route.source = route.destination.take();
    route.route = super::super::super::SftpRoute::Download;
    plan.destination = Some(destination.to_owned());
    plan.operation = Operation::Copy;
    plan.operands.push(crate::fs::Entry::from_sftp_metadata(
        b"/source/item".as_slice().into(),
        b"item".as_slice().into(),
        russh_sftp::protocol::FileAttributes {
            permissions: Some(0o100600),
            ..Default::default()
        },
        0,
    ));
    plan
}

#[test]
fn download_claims_its_source_and_representable_native_target() {
    let root = tempfile::tempdir().unwrap();
    let download = download(root.path());
    let mut chmod = download.clone();
    chmod.operation = Operation::Permissions(0o600);
    chmod.destination = None;
    chmod.sftp.as_mut().unwrap().route = super::super::super::SftpRoute::Standalone;
    let claims = footprint(&download).unwrap();
    assert_eq!(claims.len(), 3);
    let target = std::fs::canonicalize(root.path()).unwrap().join("item");
    assert!(
        claims.iter().any(
            |claim| matches!(claim, Claim::Native(claim) if claim.write && claim.path == target)
        )
    );
    let mut coordinator = Coordinator::default();

    assert!(coordinator.acquire(1, &download).unwrap());
    assert!(!coordinator.acquire(2, &chmod).unwrap());
}

#[test]
fn renamed_download_keeps_the_source_claim_before_and_after_destination_reservation() {
    let root = tempfile::tempdir().unwrap();
    let mut reader = download(root.path());
    let mut writer = reader.clone();
    writer.operation = Operation::Permissions(0o600);
    writer.destination = None;
    writer.sftp.as_mut().unwrap().route = super::super::super::SftpRoute::Standalone;
    let source = reader.sftp.as_ref().unwrap().source.clone();
    sftp_target(&mut reader, "person@host", 4, b"/other");
    let route = reader.sftp.as_mut().unwrap();
    route.source = source;
    route.route = super::super::super::SftpRoute::SameEndpoint;
    for operation in [Operation::Copy, Operation::Move] {
        let mut plan = download(root.path());
        plan.operation = operation;
        plan.incoming_name = Some("bad\0name".into());
        assert!(plan.operation_target(&plan.operands[0]).is_err());
        let mut coordinator = Coordinator::default();
        assert!(coordinator.acquire(1, &plan).unwrap());
        assert!(!coordinator.acquire(2, &writer).unwrap());
        assert_source_read_policy(&mut coordinator, &reader, operation);

        let chosen = super::super::super::OperationPath::Local(root.path().join("chosen"));
        assert!(coordinator.reserve_destination(1, chosen).unwrap());
        assert!(!coordinator.acquire(2, &writer).unwrap());
        assert_source_read_policy(&mut coordinator, &reader, operation);
        coordinator.release(1);
        assert!(coordinator.acquire(2, &writer).unwrap());
    }
}

fn assert_source_read_policy(coordinator: &mut Coordinator, reader: &Plan, operation: Operation) {
    assert_eq!(
        coordinator.acquire(3, reader).unwrap(),
        operation == Operation::Copy
    );
    coordinator.release(3);
}

#[cfg(unix)]
#[test]
fn failed_download_target_claim_leaves_no_remote_read_claim() {
    let root = tempfile::tempdir().unwrap();
    let dest = root.path().join("destination");
    std::fs::write(&dest, b"replaced directory").unwrap();
    let plan = download(&dest);
    let mut coordinator = Coordinator::default();
    let failure = coordinator.acquire(1, &plan).unwrap_err();
    assert_eq!(failure.kind(), io::ErrorKind::NotADirectory);
    assert_eq!(coordinator.active(), 0);
    std::fs::remove_file(&dest).unwrap();
    std::fs::create_dir(&dest).unwrap();
    assert!(coordinator.acquire(1, &plan).unwrap());
}
