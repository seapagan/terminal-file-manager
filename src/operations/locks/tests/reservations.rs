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
    coordinator.quarantine(1);
    assert_eq!(coordinator.active(), 0);
    assert!(!coordinator.acquire(2, &contender).unwrap());
    coordinator.release(1);
    assert!(coordinator.acquire(2, &contender).unwrap());
}
