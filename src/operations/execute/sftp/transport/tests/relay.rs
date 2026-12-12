use super::*;
use crate::{
    app::App,
    operations::{Queue, Update},
    ssh::test_sftp,
    workers::Pool,
};

#[tokio::test]
async fn approved_relay_keeps_both_leases_after_panes_release_and_preserves_link_identity() {
    let origin = DirectoryPeer::listing();
    let target = DirectoryPeer::default();
    let (source, source_peer) = test_sftp::connect(origin.clone()).await;
    let (destination, target_peer) = test_sftp::connect_at(target.clone(), "fixture@other").await;

    tokio::task::spawn_blocking(move || run_approved_link_move(source, destination))
        .await
        .unwrap();

    assert!(origin.links.lock().unwrap().is_empty());
    assert_eq!(
        target.links.lock().unwrap().as_slice(),
        [SftpString::from(LINK)]
    );
    for peer in [source_peer, target_peer] {
        tokio::time::timeout(Duration::from_secs(5), peer)
            .await
            .unwrap()
            .unwrap();
    }
}

fn run_approved_link_move(source: Session, destination: Session) {
    let mut pool = Pool::new(Default::default()).unwrap();
    let mut app = App::new(".".into());
    for (pane, session) in [(0, source), (1, destination)] {
        app.install_sftp(
            pane,
            ROOT.into(),
            std::iter::empty(),
            session.direct_endpoint().unwrap(),
            session.filesystem_identity(),
        );
        pool.install_ssh(pane, session);
    }
    app.panes[0].entries.push(Entry::from_sftp_metadata(
        LINK.into(),
        LEAF.into(),
        link_attrs(),
        0,
    ));
    app.panes[0].visible = vec![0];
    app.panes[0].select_all();
    let approval = Plan::capture_sftp_transfer(
        &app,
        &pool,
        0,
        1,
        Operation::Move,
        SftpRoute::Relay,
        Options::default(),
    )
    .unwrap();
    assert_missing_destination_lease(&approval);
    pool.release_ssh(0);
    pool.release_ssh(1);

    let mut queue = Queue::new().unwrap();
    let id = queue.submit_sftp(approval).unwrap();
    let record = completed_relay(&mut queue, id);
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    assert_eq!(record.entries[0].kind, EntryKind::Link);
    assert_eq!(record.bytes(), 0);
    drop(queue);
    pool.shutdown_ssh().unwrap();
}

fn completed_relay(queue: &mut Queue, id: u64) -> Record {
    loop {
        match queue
            .next(Duration::from_secs(5))
            .expect("relay queue update")
        {
            Update::Started { id: started } => assert_eq!(started, id),
            Update::Finished {
                id: finished,
                record,
            } => {
                assert_eq!(finished, id);
                return record;
            }
            Update::Progress {
                id: progressing, ..
            } => assert_eq!(progressing, id),
            _ => panic!("unexpected relay update"),
        }
    }
}

fn assert_missing_destination_lease(approval: &crate::operations::SftpApproval) {
    let plan = approval.plan();
    let record = approval.runtime.block_on(execute(
        plan,
        Options::default(),
        &AtomicBool::new(false),
        &approval.leases[..1],
        |_| panic!("relay started without a destination lease"),
    ));
    assert_eq!(record.entries[0].outcome, Outcome::Failed);
    assert!(
        record.entries[0]
            .detail
            .contains("relay destination unavailable")
    );
}
