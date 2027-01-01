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
fn queued_transfer_summary_shows_only_frozen_remote_roots() {
    let mut pool = Pool::new(Default::default()).unwrap();
    let runtime = pool.operation_runtime().unwrap();
    let (wire, _) = test_sftp::copy_peer::adapter_peer(Default::default());
    let (source, peer) = runtime.block_on(test_sftp::connect_at(wire.clone(), "src@host:2200"));
    pool.install_ssh(0, source);
    pool.install_connection(1, pool.operation_lease(0).unwrap());
    for route in [
        SftpRoute::Upload,
        SftpRoute::Download,
        SftpRoute::SameEndpoint,
        SftpRoute::SameEndpointStream,
    ] {
        assert_summary(&pool, route);
    }
    let (target, other) = runtime.block_on(test_sftp::connect_at(wire, "dst@host:2201"));
    pool.install_ssh(1, target);
    assert_summary(&pool, SftpRoute::Relay);
    pool.shutdown_ssh().unwrap();
    runtime.block_on(peer).unwrap();
    runtime.block_on(other).unwrap();
}

fn assert_summary(pool: &Pool, route: SftpRoute) {
    use super::sftp_mutation_tests::screen;
    let (root, mut c, _queue, _) = fixture();
    super::tests::install_listing(&mut c, root.path());
    if route == SftpRoute::Download {
        c.app.panes.swap(0, 1);
    }
    let extra = if route == SftpRoute::Relay { 1_000 } else { 0 };
    let plan = captured_plan(&mut c, pool, route, extra);
    assert_eq!(plan.operands.len(), 2 + extra);
    c.app = crate::app::App::new(root.path().into());
    c.register_operation(11, plan, Options::default(), None);
    key(&mut c, KeyCode::F(9));
    let summary = screen(&c, 140);
    let target = if route == SftpRoute::Relay {
        "dst@host:2201"
    } else {
        "src@host:2200"
    };
    assert_eq!(
        summary.matches("From: sftp://src@host:2200/source").count(),
        usize::from(route != SftpRoute::Upload),
        "{summary}"
    );
    assert_eq!(
        summary
            .matches(&format!("To: sftp://{target}/destination"))
            .count(),
        usize::from(route != SftpRoute::Download),
        "{summary}"
    );
    assert!(!summary.contains("Planned source"));
    if route == SftpRoute::Relay {
        let narrow = screen(&c, 34);
        assert!(narrow.contains("From: sftp://src@host"), "{narrow}");
        assert!(narrow.contains("To: sftp://dst@host"), "{narrow}");
        assert!(narrow.contains('…'));
        key(&mut c, KeyCode::Char('e'));
        // Evidence lists operand names before the full path pairs.
        c.app.operations.scroll = c.app.operations.history[0].plan.operands.len();
        let evidence = screen(&c, 140);
        assert!(
            evidence.contains("sftp://src@host:2200/source/done"),
            "{evidence}"
        );
        assert!(
            evidence.contains("sftp://dst@host:2201/destination/done"),
            "{evidence}"
        );
    }
}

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
    let plan = captured_plan(&mut controller, pool, route, 0);
    let record = failed_attempt(&plan);
    controller.register_operation(70, plan, Options { checksum: true }, None);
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

    assert_retry_disclosure(&mut controller, route);
    key(&mut controller, KeyCode::F(4));
    key(&mut controller, KeyCode::Enter);
    let [Intent::SubmitRetry(plan, _, 70)] = controller.app.operations.outbox.as_slice() else {
        panic!("confirmation must submit the same frozen retry");
    };
    assert_eq!(plan.approved_sftp_route().unwrap().0, route);
    assert_eq!(plan.operands.len(), 1);
    assert!(plan.clone().approve_sftp_retry(pool).is_ok());
}

fn assert_retry_disclosure(c: &mut Controller, route: SftpRoute) {
    use crossterm::event::{Event, KeyEvent, KeyModifiers};
    let short = crate::ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 80, 12));
    assert!(!short.operation_enabled(KeyCode::Enter));
    let button = short
        .operation_controls
        .iter()
        .find(|control| control.target == crate::ui::OperationTarget::Key(KeyCode::Enter))
        .unwrap();
    assert!(
        short
            .operation_target(button.area.x, button.area.y)
            .is_none()
    );
    c.handle(
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        &short,
        Duration::ZERO,
    );
    assert!(c.app.operations.outbox.is_empty());
    let screen = super::sftp_mutation_tests::screen(c, 120);
    let target = if route == SftpRoute::Relay {
        "dst@host:2201"
    } else {
        "src@host:2200"
    };
    assert!(
        screen.contains("From: sftp://src@host:2200/source"),
        "{screen}"
    );
    assert!(
        screen.contains(&format!("To: sftp://{target}/destination")),
        "{screen}"
    );
    let label = if route == SftpRoute::Relay {
        "Client relay"
    } else {
        "Client streaming"
    };
    assert!(screen.contains(&format!("Route: {label}")), "{screen}");
    assert!(
        screen.contains("Verification: SHA-256 + metadata"),
        "{screen}"
    );
    assert!(!screen.contains("reread") && !screen.contains("File data enters"));
}

fn captured_plan(controller: &mut Controller, pool: &Pool, route: SftpRoute, extra: usize) -> Plan {
    install_remote_panes(controller, pool, route, extra);
    controller.app.panes[0].select_all();
    Plan::capture_sftp_transfer(
        &controller.app,
        pool,
        0,
        1,
        if route == SftpRoute::SameEndpoint {
            Operation::Move
        } else {
            Operation::Copy
        },
        route,
        Options {
            checksum: matches!(route, SftpRoute::Relay | SftpRoute::SameEndpointStream),
        },
    )
    .unwrap()
    .plan()
    .clone()
}

fn install_remote_panes(controller: &mut Controller, pool: &Pool, route: SftpRoute, extra: usize) {
    for (pane, directory) in [(0, "/source"), (1, "/destination")] {
        if matches!(
            (pane, route),
            (0, SftpRoute::Upload) | (1, SftpRoute::Download)
        ) {
            continue;
        }
        let lease = pool.operation_lease(pane).unwrap();
        let mut names = vec![String::from("done"), String::from("pending")];
        if pane == 0 {
            names.extend((0..extra).map(|index| format!("entry-{index}")));
        }
        let entries = names.iter().map(|name| {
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
