use super::*;
use std::collections::BTreeSet;

const PERMITTED_DEPTH: usize = 128;
const SIBLING: &[u8] = b"/parent/sibling";
const DEPTH_REFUSAL: &str = "SFTP inventory exceeds the recursive preview depth limit";

#[tokio::test]
async fn queued_deep_inventory_and_revalidation_stop_before_the_first_deletion() {
    let wire = Wire::default();
    let (directories, file) = seed_boundary(&wire);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let session = Arc::new(session);
    // The first root is valid in all cases. No mutation may start before the
    // second root has passed the same preflight.
    let (plan, parent) = roots(&wire, &session, &[SIBLING, TREE]);
    let lease = session.clone();
    tokio::task::spawn_blocking(move || {
        check_queued_previews(&wire, &directories, &file, &parent, plan, lease);
    })
    .await
    .unwrap();
    test_sftp::finish(Arc::try_unwrap(session).ok().unwrap(), peer).await;
}

fn seed_boundary(wire: &Wire) -> (Vec<Vec<u8>>, Vec<u8>) {
    for path in [b"/".as_slice(), b"/parent"] {
        wire.insert(path, 0o40755, None, None);
    }
    wire.insert(SIBLING, 0o100644, Some(5), None);
    let directories: Vec<_> = (0..=PERMITTED_DEPTH)
        .map(|depth| [TREE, &b"/d".repeat(depth)].concat())
        .collect();
    for directory in &directories {
        wire.insert(directory, 0o40755, None, None);
    }
    let file = [&directories[PERMITTED_DEPTH - 1][..], b"/file-\xfe"].concat();
    wire.insert(&file, 0o100644, Some(7), None);
    (directories, file)
}

fn check_queued_previews(
    wire: &Wire,
    directories: &[Vec<u8>],
    file: &[u8],
    parent: &SftpPath,
    plan: Plan,
    lease: Arc<Session>,
) {
    let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
    pool.attach_sftp(lease);
    let mut queue = Queue::new().unwrap();
    let fresh = plan.clone().approve_sftp_mutation(&pool).unwrap();
    let id = queue.preview_sftp(fresh).unwrap();
    let Update::Preview { plan: approved, .. } = completed(&mut queue, id) else {
        panic!("the boundary inventory must be approvable");
    };
    assert_boundary_inventory(
        approved.preview.as_ref().unwrap(),
        parent,
        directories,
        file,
    );
    assert_eq!(wire.requests.lock().unwrap().removals, 0);

    wire.insert(file, 0o100644, Some(8), None);
    let deletion = (*approved).clone().approve_sftp_mutation(&pool).unwrap();
    let id = queue.submit_sftp(deletion).unwrap();
    assert_refused(
        completed(&mut queue, id),
        Outcome::Changed,
        "SFTP subtree changed",
    );
    assert_eq!(wire.requests.lock().unwrap().removals, 0);
    wire.insert(file, 0o100644, Some(7), None);

    let too_deep = [directories.last().unwrap().as_slice(), b"/extra"].concat();
    wire.insert(&too_deep, 0o100644, Some(1), None);
    let fresh = plan.approve_sftp_mutation(&pool).unwrap();
    let id = queue.preview_sftp(fresh).unwrap();
    assert_refused(completed(&mut queue, id), Outcome::Failed, DEPTH_REFUSAL);
    assert_eq!(wire.requests.lock().unwrap().removals, 0);

    let deletion = approved.approve_sftp_mutation(&pool).unwrap();
    let id = queue.submit_sftp(deletion).unwrap();
    assert_refused(completed(&mut queue, id), Outcome::Failed, DEPTH_REFUSAL);
    assert_eq!(wire.requests.lock().unwrap().removals, 0);
}

fn completed(queue: &mut Queue, id: u64) -> Update {
    assert!(matches!(
        queue.next(Duration::from_secs(10)),
        Some(Update::Started { id: started }) if started == id
    ));
    let update = queue.next(Duration::from_secs(10)).expect("queued result");
    assert!(matches!(
        &update,
        Update::Preview { id: done, .. } | Update::Finished { id: done, .. } if *done == id
    ));
    update
}

fn assert_boundary_inventory(
    preview: &Preview,
    parent: &SftpPath,
    directories: &[Vec<u8>],
    file: &[u8],
) {
    assert_eq!(
        (preview.directories, preview.files, preview.bytes),
        (129, 2, 12)
    );
    let tree = preview
        .sftp_entries(&parent.child(b"tree").unwrap())
        .unwrap();
    assert_eq!(tree.len(), 130);
    let actual: BTreeSet<_> = tree.iter().map(|entry| entry.path.as_bytes()).collect();
    let expected = directories
        .iter()
        .map(Vec::as_slice)
        .chain([file])
        .collect();
    assert_eq!(actual, expected);
    let boundary_file = tree
        .iter()
        .find(|entry| entry.path.as_bytes() == file)
        .unwrap();
    assert_eq!(boundary_file.attributes.size, Some(7));
    let sibling = preview
        .sftp_entries(&parent.child(b"sibling").unwrap())
        .unwrap();
    assert_eq!(sibling.len(), 1);
    assert_eq!(sibling[0].path.as_bytes(), SIBLING);
    assert_eq!(sibling[0].attributes.size, Some(5));
    assert!(preview.sftp_entries(parent).is_none());
}

fn assert_refused(update: Update, outcome: Outcome, diagnostic: &str) {
    let Update::Finished { record, .. } = update else {
        panic!("invalid scope must return a failure instead of a preview");
    };
    assert_eq!(record.entries.len(), 2);
    assert!(
        record.entries.iter().all(|entry| {
            entry.outcome == outcome
                && entry.detail.contains(diagnostic)
                && entry.recovery.is_none()
        }),
        "{record:?}"
    );
}
