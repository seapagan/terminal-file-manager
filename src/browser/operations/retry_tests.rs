use super::{
    tests::{fixture, key},
    *,
};
use crate::{
    fs::{Entry, EntryKind},
    operations::{EntryResult, Operation, Outcome, Record, SftpRoute, Update},
    ssh::test_sftp,
};
use crossterm::event::KeyCode;
use russh_sftp::protocol::FileAttributes;

mod retained_stage;

#[test]
fn client_stream_and_relay_retries_require_confirmation_with_frozen_operands() {
    let mut pool = Pool::new(Default::default()).unwrap();
    let runtime = pool.operation_runtime().unwrap();
    let (wire, _) = test_sftp::copy_peer::adapter_peer(Default::default());
    let (source, source_peer) =
        runtime.block_on(test_sftp::connect_at(wire.clone(), "src@host:2200"));
    let (target, target_peer) = runtime.block_on(test_sftp::connect_at(wire, "dst@host:2201"));
    pool.install_ssh(0, source);
    let source = pool.operation_lease(0).unwrap();

    pool.install_connection(1, source);
    assert_retry_confirmation(&mut pool, SftpRoute::SameEndpointStream);
    pool.install_ssh(1, target);
    assert_retry_confirmation(&mut pool, SftpRoute::Relay);

    pool.shutdown_ssh().unwrap();
    runtime.block_on(source_peer).unwrap();
    runtime.block_on(target_peer).unwrap();
}

fn assert_retry_confirmation(pool: &mut Pool, route: SftpRoute) {
    let (_root, mut controller, mut queue, _) = fixture();
    let plan = captured_plan(&mut controller, pool, route);
    let record = failed_attempt(&plan);
    controller.register_operation(70, plan, Options::default(), None);
    controller.complete_operation(Update::Finished { id: 70, record });
    controller.app.panes[0].entries.clear();
    controller.app.panes[0].refilter();
    controller.app.active = 1;
    key(&mut controller, KeyCode::F(9));
    key(&mut controller, KeyCode::Char('r'));
    submit_with_pool(&mut controller, &mut queue, pool);
    let Some(Dialog::TransferRetry { plan, parent: 70 }) = &controller.app.operations.dialog else {
        panic!("streaming retry must wait for consent");
    };
    assert_eq!(plan.approved_sftp_route().unwrap().0, route);
    assert_eq!(plan.operands.len(), 1);
    let paths = plan.operation_paths(&plan.operands[0]).unwrap();
    assert_eq!(paths.0.to_string(), "sftp://src@host:2200/source/pending");
    assert!(
        paths
            .1
            .unwrap()
            .to_string()
            .ends_with("/destination/pending")
    );
    assert!(queue.next(Duration::ZERO).is_none());

    key(&mut controller, KeyCode::F(4));
    key(&mut controller, KeyCode::Enter);
    let [Intent::SubmitRetry(plan, _, 70)] = controller.app.operations.outbox.as_slice() else {
        panic!("confirmation must submit the same frozen retry");
    };
    assert_eq!(plan.approved_sftp_route().unwrap().0, route);
    assert_eq!(plan.operands.len(), 1);
    assert!(plan.clone().approve_sftp_retry(pool).is_ok());
}

fn captured_plan(controller: &mut Controller, pool: &Pool, route: SftpRoute) -> Plan {
    for (pane, directory) in [(0, "/source"), (1, "/destination")] {
        let lease = pool.operation_lease(pane).unwrap();
        let entries = ["done", "pending"].into_iter().map(|name| {
            Entry::from_sftp_metadata(
                format!("{directory}/{name}").as_bytes().into(),
                name.as_bytes().into(),
                FileAttributes {
                    permissions: Some(0o100644),
                    ..Default::default()
                },
                0,
            )
        });
        controller.app.install_sftp(
            pane,
            directory.into(),
            std::iter::empty(),
            lease.endpoint().unwrap(),
            lease.filesystem_identity(),
        );
        controller.app.panes[pane].entries.extend(entries);
        controller.app.panes[pane].refilter();
    }
    controller.app.panes[0].select_all();
    Plan::capture_sftp_transfer(
        &controller.app,
        pool,
        0,
        1,
        Operation::Copy,
        route,
        Options::default(),
    )
    .unwrap()
    .plan()
    .clone()
}

fn failed_attempt(plan: &Plan) -> Record {
    let entries = plan
        .operands
        .iter()
        .map(|operand| {
            let (source, destination) = plan.operation_paths(operand).unwrap();
            let completed = operand.name == "done";
            EntryResult {
                source,
                destination,
                outcome: if completed {
                    Outcome::Completed
                } else {
                    Outcome::Failed
                },
                kind: EntryKind::File,
                trash: None,
                recovery: None,
                bytes: 0,
                checksum_verified: false,
                destination_committed: completed,
                created_directory: false,
                retry_directory: None,
                inspection: None,
                detail: String::new(),
            }
        })
        .collect();
    Record { entries }
}
