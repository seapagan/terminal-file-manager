use super::*;
use crate::{app::App, fs::IgnoreContext, ssh::test_sftp, workers::Pool};

#[test]
fn partial_upload_retry_keeps_only_the_unfinished_native_source_and_exact_remote_target() {
    let local = tempfile::tempdir().unwrap();
    for name in ["done", "retry"] {
        std::fs::write(local.path().join(name), name).unwrap();
    }
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    let runtime = pool.operation_runtime().unwrap();
    let (wire, _) = test_sftp::copy_peer::adapter_peer(Default::default());
    let (session, peer) = runtime.block_on(test_sftp::connect(wire));
    let mut app = upload_app(local.path(), &session);
    pool.install_ssh(1, session);

    let source = Plan::capture_transfer_source(&app.panes[0], Operation::Copy).unwrap();
    assert_eq!(source.operation, Operation::Copy);
    assert!(source.destination.is_none());

    let approval = Plan::capture_sftp_transfer(
        &app,
        &pool,
        0,
        1,
        Operation::Copy,
        SftpRoute::Upload,
        Default::default(),
    )
    .unwrap();
    let retry = partial_upload_retry(approval.plan(), local.path());
    let expected = retry.operation_paths(&retry.operands[0]).unwrap();
    let approval_retry = retry.approve_sftp_retry(&pool).unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &approval_retry.leases[0],
        &approval.leases[0]
    ));
    let (source, Some(OperationPath::Sftp(target))) = expected else {
        panic!("retry must preserve the SFTP destination");
    };
    assert_eq!(
        source.as_local(),
        Some(local.path().join("retry").as_path())
    );
    assert_eq!(target.as_bytes(), b"/approved-\xff/retry");
    assert_same_endpoint_retry_preserves_lease(&mut app, &mut pool);
    drop((approval, approval_retry));
    pool.shutdown_ssh().unwrap();
    runtime.block_on(peer).unwrap();
}

fn upload_app(root: &std::path::Path, session: &crate::ssh::Session) -> App {
    let mut app = App::new(root.into());
    let listing = crate::fs::list(root, &IgnoreContext::isolated(), &false.into()).unwrap();
    assert!(app.complete_listing(0, 1, Ok(listing)));
    app.panes[0].select_all();
    app.install_sftp(
        1,
        b"/approved-\xff".as_slice().into(),
        std::iter::empty(),
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
    );
    app
}

fn partial_upload_retry(plan: &Plan, root: &std::path::Path) -> Plan {
    let receipt = |name: &str, outcome| {
        let source = OperationPath::Local(root.join(name));
        let entry = plan
            .operands
            .iter()
            .find(|entry| entry.local_path() == &root.join(name))
            .unwrap();
        EntryResult {
            source,
            destination: plan.operation_target(entry).unwrap(),
            kind: EntryKind::File,
            outcome,
            recovery: None,
            trash: None,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: String::new(),
        }
    };
    let done = receipt("done", Outcome::Completed);
    let retry = plan
        .retry(&Record {
            entries: vec![done.clone(), receipt("retry", Outcome::Failed)],
        })
        .unwrap();
    assert_eq!(retry.operands.len(), 1);
    assert!(retry.already_transferred(&done.source));
    assert!(
        plan.retry(&Record {
            entries: vec![done.clone(), receipt("retry", Outcome::OutcomeUnknown)]
        })
        .is_err()
    );
    assert!(
        plan.retry(&Record {
            entries: vec![done, receipt("retry", Outcome::Completed)]
        })
        .is_err()
    );
    retry
}

fn assert_same_endpoint_retry_preserves_lease(app: &mut App, pool: &mut Pool) {
    let lease = pool.operation_lease(1).unwrap();
    install_remote_source(app, &lease);
    pool.install_connection(0, lease);
    let approval = Plan::capture_sftp_transfer(
        app,
        pool,
        0,
        1,
        Operation::Copy,
        SftpRoute::SameEndpointStream,
        Default::default(),
    )
    .unwrap();
    let plan = approval.plan();
    let (source, destination) = plan.operation_paths(&plan.operands[0]).unwrap();
    let record = Record {
        entries: vec![EntryResult {
            source,
            destination,
            ..result(b"/source/item", EntryKind::File, Outcome::Failed)
        }],
    };
    let retry = plan
        .retry(&record)
        .unwrap()
        .approve_sftp_retry(pool)
        .unwrap();
    assert_eq!(
        retry.plan().approved_sftp_route().unwrap().0,
        SftpRoute::SameEndpointStream
    );
    assert!(std::sync::Arc::ptr_eq(
        &retry.leases[0],
        &approval.leases[0]
    ));
}

fn install_remote_source(app: &mut App, lease: &crate::workers::Connection) {
    app.install_sftp(
        0,
        b"/source".as_slice().into(),
        std::iter::empty(),
        lease.endpoint().unwrap(),
        lease.filesystem_identity(),
    );
    let pane = &mut app.panes[0];
    pane.entries.push(Entry::from_sftp_metadata(
        b"/source/item".as_slice().into(),
        b"item".as_slice().into(),
        FileAttributes {
            permissions: Some(0o100644),
            ..Default::default()
        },
        0,
    ));
    pane.refilter();
    pane.select_all();
}

#[test]
fn indexed_retry_preserves_operand_order_and_uses_the_full_sftp_namespace() {
    let mut plan = download_plan(b"/source/00000", b"00000", 0o100644);
    plan.operands = (0..10_000)
        .map(|index| {
            let name = format!("{index:05}");
            Entry::from_sftp_metadata(
                format!("/source/{name}").as_bytes().into(),
                name.as_bytes().into(),
                FileAttributes {
                    permissions: Some(0o100644),
                    ..Default::default()
                },
                index,
            )
        })
        .collect();
    let mut entries: Vec<_> = (1..9_999)
        .rev()
        .map(|index| {
            result(
                format!("/source/{index:05}").as_bytes(),
                EntryKind::File,
                Outcome::Completed,
            )
        })
        .collect();
    entries.push(completed_in_other_namespace());
    entries.push(EntryResult {
        source: std::path::PathBuf::from("/source/09999").into(),
        ..result(b"/source/09999", EntryKind::File, Outcome::Completed)
    });
    let record = Record { entries };
    assert!(plan.retry_eligibility(&record).is_ok());
    let retry = plan.retry(&record).unwrap();
    assert_eq!(
        retry
            .operands
            .iter()
            .map(|entry| entry.name.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["00000", "09999"]
    );
}

fn completed_in_other_namespace() -> EntryResult {
    EntryResult {
        source: OperationPath::Sftp(
            SftpPath::new(
                crate::ssh::endpoint::Endpoint::parse("other@host").unwrap(),
                crate::ssh::FilesystemIdentity {
                    host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
                    authentication: crate::ssh::Authentication::Password,
                },
                b"/source/00000",
            )
            .unwrap(),
        ),
        ..result(b"/source/00000", EntryKind::File, Outcome::Completed)
    }
}
