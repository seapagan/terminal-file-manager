use super::*;

#[tokio::test]
async fn download_rejects_a_retargeted_link_after_replacement_approval() {
    use crate::{operations::backend::SftpPlan, ssh::test_sftp};

    let wire = DirectoryPeer::listing();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let root = tempfile::tempdir().unwrap();
    let destination = root.path().join("downloaded-link");
    fs::write(&destination, b"original").unwrap();
    let mut plan = Plan::mkdir(root.path().into());
    plan.operation = Operation::Copy;
    plan.incoming_name = Some("downloaded-link".into());
    plan.sftp = Some(SftpPlan {
        source: Some(remote_path(&session, ROOT)),
        destination: None,
        route: SftpRoute::Download,
        options: Options::default(),
    });
    plan.operands
        .push(Item::remote(&remote_path(&session, LINK), link_attrs()).entry);
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |event| {
            if matches!(event, Event::Conflict { .. }) {
                *wire.target.lock().unwrap() = Some(b"../missing-\xfe");
            }
            Decision::Replace
        },
    )
    .await;
    assert!(wire.target.lock().unwrap().is_some());
    assert_eq!(record.entries[0].outcome, Outcome::Changed, "{record:?}");
    assert!(!record.entries[0].destination_committed);
    assert_eq!(fs::read(destination).unwrap(), b"original");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    test_sftp::finish(session, peer).await;
}
