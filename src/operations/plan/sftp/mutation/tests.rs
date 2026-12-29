use super::*;
use crate::{
    app::App,
    fs::{Entry, EntryKind},
    operations::{Coordinator, EntryResult, Outcome, Record},
    ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint},
};
use russh::keys::ssh_key::Fingerprint;
use russh_sftp::protocol::FileAttributes;

const ROOT: &[u8] = b"/root-\xff";
const ENTRY: &[u8] = b"/root-\xff/file-\xfe";

fn identity() -> FilesystemIdentity {
    FilesystemIdentity {
        host_key: Fingerprint::Sha256([1; 32]),
        authentication: Authentication::Password,
    }
}

fn install(app: &mut App, endpoint: Endpoint, identity: FilesystemIdentity, path: &[u8]) {
    app.install_sftp(0, path.into(), std::iter::empty(), endpoint, identity);
}

fn entry(path: &[u8], name: &[u8]) -> Entry {
    Entry::from_sftp_metadata(
        path.into(),
        name.into(),
        FileAttributes {
            permissions: Some(0o100644),
            size: Some(7),
            ..Default::default()
        },
        0,
    )
}

fn app() -> App {
    let mut app = App::new("native".into());
    install(
        &mut app,
        Endpoint::parse("fixture@host").unwrap(),
        identity(),
        ROOT,
    );
    let pane = &mut app.panes[0];
    pane.entries.push(entry(ENTRY, b"file-\xfe"));
    pane.refilter();
    pane.move_cursor(1, 10);
    app
}

fn named(app: &App, operation: Operation, name: &str) -> Plan {
    let mut plan = Plan::capture_sftp_mutation(&app.panes[0], operation).unwrap();
    plan.incoming_name = Some(name.into());
    plan
}

#[test]
fn captures_raw_source_and_exact_named_destination() {
    let app = app();
    let plan = named(&app, Operation::Rename, "renamed%\\literal");
    let (OperationPath::Sftp(source), Some(OperationPath::Sftp(target))) =
        plan.operation_paths(&plan.operands[0]).unwrap()
    else {
        panic!("expected frozen SFTP paths");
    };
    assert_eq!(source.as_bytes(), ENTRY);
    assert_eq!(target.as_bytes(), b"/root-\xff/renamed%\\literal");
    assert_eq!(plan.sftp_mutation_root().unwrap().as_bytes(), ROOT);
    assert_eq!(plan.approved_sftp_route().unwrap().0, SftpRoute::Standalone);
    assert!(plan.destination.is_none());
    plan.validate_directories().unwrap();
}

#[test]
fn creates_use_the_frozen_root_even_with_no_current_row() {
    let mut app = app();
    app.panes[0].entries.clear();
    app.panes[0].refilter();
    for operation in [Operation::CreateFile, Operation::Mkdir] {
        let plan = named(&app, operation, "new");
        assert!(plan.operands.is_empty());
        assert_eq!(
            plan.sftp_mutation_target().unwrap().unwrap().as_bytes(),
            b"/root-\xff/new"
        );
        plan.validate_directories().unwrap();
    }
    assert!(Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).is_err());
}

#[test]
fn blocks_unready_scope_and_unsupported_operations() {
    let mut app = app();
    assert!(Plan::capture_sftp_mutation(&app.panes[1], Operation::CreateFile).is_err());
    for operation in [Operation::Copy, Operation::Move, Operation::ReadOnly(true)] {
        assert!(Plan::capture_sftp_mutation(&app.panes[0], operation).is_err());
    }
    app.panes[0].listing = true;
    assert!(Plan::capture_sftp_mutation(&app.panes[0], Operation::Mkdir).is_err());
    app.panes[0].listing = false;
    app.panes[0].entries[0] = entry(b"/different/file-\xfe", b"file-\xfe");
    assert!(Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).is_err());
}

#[test]
fn rename_requires_one_operand_and_a_distinct_valid_component() {
    let mut app = app();
    let mut plan = Plan::capture_sftp_mutation(&app.panes[0], Operation::Rename).unwrap();
    assert!(plan.validate_sftp_mutation().is_err());
    for name in ["", ".", "..", "a/b", "name/", "bad\0name"] {
        plan.incoming_name = Some(name.into());
        assert!(plan.validate_sftp_mutation().is_err(), "{name:?}");
    }
    let existing = entry(b"/root-\xff/plain", b"plain");
    app.panes[0].entries.push(existing.clone());
    app.panes[0].refilter();
    plan.operands = vec![existing];
    plan.incoming_name = Some("plain".into());
    assert!(plan.validate_sftp_mutation().is_err());
    plan.operands.push(app.panes[0].entries[0].clone());
    plan.incoming_name = Some("other".into());
    assert!(plan.validate_sftp_mutation().is_err());
}

#[test]
fn standalone_claims_block_only_overlapping_operands_and_named_destinations() {
    let app = app();
    let untargeted = named(&app, Operation::CreateFile, "unrelated");
    let destination = named(&app, Operation::Mkdir, "target");
    let mut same_source = Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).unwrap();
    let rename = named(&app, Operation::Rename, "target");
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, &rename).unwrap());
    coordinator.quarantine(1);
    assert!(!coordinator.acquire(2, &destination).unwrap());
    assert!(!coordinator.acquire(3, &same_source).unwrap());
    assert!(coordinator.acquire_with_distinct_names(4, &untargeted));
    coordinator.release(1);
    assert!(coordinator.acquire_with_distinct_names(3, &same_source));
    coordinator.release(3);
    same_source.operation = Operation::Permissions(0o600);
    assert!(coordinator.acquire_with_distinct_names(3, &same_source));
    coordinator.release(4);
    let mut invalid = destination;
    invalid.incoming_name = Some("../escape".into());
    assert!(coordinator.acquire(2, &invalid).is_err());
}

#[test]
fn refresh_tracks_exact_effects_without_refreshing_unrelated_sibling_trees() {
    let app = app();
    let root = named(&app, Operation::Mkdir, "new")
        .sftp_mutation_root()
        .unwrap()
        .clone();
    let rename = named(&app, Operation::Rename, "new");
    assert!(rename.affects_sftp_directory(&root));
    assert!(rename.affects_sftp_directory(&root.child(b"file-\xfe").unwrap()));
    assert!(rename.affects_sftp_directory(&root.child(b"new").unwrap()));
    assert!(!rename.affects_sftp_directory(&root.child(b"unrelated").unwrap()));
    for operation in [Operation::Delete, Operation::Permissions(0o644)] {
        let plan = Plan::capture_sftp_mutation(&app.panes[0], operation).unwrap();
        assert!(plan.affects_sftp_directory(&root));
        assert!(!plan.affects_sftp_directory(&root.child(b"new").unwrap()));
    }
    let create = named(&app, Operation::CreateFile, "new");
    assert!(create.affects_sftp_directory(&root));
    assert!(!create.affects_sftp_directory(&root.child(b"file-\xfe").unwrap()));
}

fn record(plan: &Plan, outcome: Outcome) -> Record {
    let source = plan
        .sftp_mutation_target()
        .unwrap()
        .map(OperationPath::Sftp)
        .unwrap_or_else(|| plan.operation_source(&plan.operands[0]).unwrap());
    Record {
        entries: vec![EntryResult {
            source,
            destination: None,
            recovery: None,
            trash: None,
            kind: EntryKind::File,
            outcome,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            retry_directory: None,
            inspection: None,
            detail: String::new(),
        }],
    }
}

#[test]
fn retry_preserves_create_intent_and_refuses_completed_or_unknown_outcomes() {
    let app = app();
    let mut plan = named(&app, Operation::CreateFile, "new");
    plan.originating_pane = Some(0);
    for outcome in [
        Outcome::Completed,
        Outcome::OutcomeUnknown,
        Outcome::SafetyIncident,
    ] {
        assert!(plan.retry(&record(&plan, outcome)).is_err());
    }
    let retry = plan.retry(&record(&plan, Outcome::Failed)).unwrap();
    assert_eq!(retry.originating_pane, Some(0));
    assert_eq!(retry.sftp_mutation_root(), plan.sftp_mutation_root());
    assert_eq!(
        retry.sftp_mutation_target().unwrap(),
        plan.sftp_mutation_target().unwrap()
    );
}

#[test]
fn retry_excludes_acknowledged_sources_and_retains_frozen_pending_sources() {
    let app = app();
    let mut plan = Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).unwrap();
    let done = record(&plan, Outcome::Completed);
    assert!(plan.retry(&done).is_err());
    plan.operands.push(entry(b"/root-\xff/other", b"other"));
    let retry = plan.retry(&done).unwrap();
    assert_eq!(retry.operands.len(), 1);
    assert_eq!(retry.operands[0].remote_name(), Some(b"other".as_slice()));
    assert_eq!(retry.sftp_mutation_root(), plan.sftp_mutation_root());
    assert!(retry.already_transferred(&done.entries[0].source));
}

#[derive(Clone)]
struct IdleSftp;

impl russh_sftp::server::Handler for IdleSftp {
    type Error = russh_sftp::server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("plan approval must not issue SFTP requests");
    }
}

#[test]
fn approval_and_retry_bind_the_frozen_authenticated_namespace() {
    let mut pool = crate::workers::Pool::new(crate::fs::IgnoreContext::isolated()).unwrap();
    let runtime = pool.operation_runtime().unwrap();
    let (session, server) = runtime.block_on(crate::ssh::test_sftp::connect(IdleSftp));
    let endpoint = session.direct_endpoint().unwrap();
    let authenticated = session.filesystem_identity();
    let mut app = app();

    install(&mut app, endpoint.clone(), authenticated.clone(), ROOT);
    let mut plan = named(&app, Operation::CreateFile, "new");
    plan.originating_pane = Some(0);
    assert!(plan.clone().approve_sftp_mutation(&pool).is_err());
    pool.install_ssh(1, session);
    let lease = pool.operation_lease(1).unwrap();

    assert_namespace_mismatch(&mut app, &endpoint, &authenticated, &pool);
    install(&mut app, endpoint, authenticated, b"/navigated");
    let approval = plan.clone().approve_sftp_mutation(&pool).unwrap();
    assert!(std::sync::Arc::ptr_eq(&approval.leases[0], &lease));
    assert_eq!(
        approval.plan().sftp_mutation_root().unwrap().as_bytes(),
        ROOT
    );
    drop(lease);
    assert_retry_reuses_live_lease(&mut pool, &approval, &plan);
    drop(approval);
    pool.shutdown_ssh().unwrap();
    runtime.block_on(server).unwrap();
}

fn assert_retry_reuses_live_lease(
    pool: &mut crate::workers::Pool,
    approval: &SftpApproval,
    plan: &Plan,
) {
    pool.release_ssh(1);
    let lease = &approval.leases[0];
    assert!(plan.clone().approve_sftp_mutation(pool).is_err());
    assert!(
        plan.sftp_mutation_root()
            .unwrap()
            .matches_connection(&approval.leases[0])
    );
    pool.install_connection(0, lease.clone());
    let retry = plan
        .retry(&record(plan, Outcome::Failed))
        .unwrap()
        .approve_sftp_retry(pool)
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&retry.leases[0], lease));
    assert_eq!(retry.plan().originating_pane, Some(0));
}

fn assert_namespace_mismatch(
    app: &mut App,
    endpoint: &Endpoint,
    authenticated: &FilesystemIdentity,
    pool: &crate::workers::Pool,
) {
    for other_identity in [
        FilesystemIdentity {
            authentication: Authentication::Interactive,
            ..authenticated.clone()
        },
        FilesystemIdentity {
            host_key: Fingerprint::Sha256([23; 32]),
            ..authenticated.clone()
        },
    ] {
        install(app, endpoint.clone(), other_identity, ROOT);
        assert!(
            named(app, Operation::CreateFile, "new")
                .approve_sftp_mutation(pool)
                .is_err()
        );
    }

    install(
        app,
        Endpoint::parse("fixture@other").unwrap(),
        authenticated.clone(),
        ROOT,
    );
    assert!(
        named(app, Operation::CreateFile, "new")
            .approve_sftp_mutation(pool)
            .is_err()
    );
}

#[test]
fn filtered_marks_cannot_expand_delete_scope_or_make_rename_ambiguous() {
    let mut app = app();
    let pane = &mut app.panes[0];
    pane.entries.push(entry(b"/root-\xff/other", b"other"));
    pane.refilter();
    pane.select_all();
    assert!(Plan::capture_sftp_mutation(pane, Operation::Rename).is_err());
    let plan = Plan::capture_sftp_mutation(pane, Operation::Delete).unwrap();
    assert_eq!(plan.operands.len(), 2);
    pane.filter = "other".into();
    pane.refilter();
    let plan = Plan::capture_sftp_mutation(pane, Operation::Rename).unwrap();
    assert_eq!(plan.operands.len(), 1);
    assert_eq!(plan.operands[0].remote_name(), Some(b"other".as_slice()));
    assert!(
        Plan::capture_sftp_mutation(pane, Operation::Mkdir)
            .unwrap()
            .operands
            .is_empty()
    );
}

#[test]
fn source_only_mutations_exclude_a_reader_of_the_same_operand() {
    let app = app();
    let mut read = Plan::capture_transfer_source(&app.panes[0], Operation::Copy).unwrap();
    let mutation =
        Plan::capture_sftp_mutation(&app.panes[0], Operation::Permissions(0o600)).unwrap();
    let root = mutation.sftp_mutation_root().unwrap();
    read.sftp = Some(backend::SftpPlan {
        source: Some(root.clone()),
        destination: Some(root.parent().unwrap().child(b"elsewhere").unwrap()),
        route: SftpRoute::SameEndpointStream,
        options: Default::default(),
    });
    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, &read).unwrap());
    assert!(!coordinator.acquire(2, &mutation).unwrap());
    coordinator.release(1);
    assert!(coordinator.acquire(2, &mutation).unwrap());
    assert!(!coordinator.acquire(1, &read).unwrap());
}

#[test]
fn approval_rejects_invalid_plans_before_resolving_a_lease() {
    let app = app();
    let pool = crate::workers::Pool::new(crate::fs::IgnoreContext::isolated()).unwrap();
    let missing_name = Plan::capture_sftp_mutation(&app.panes[0], Operation::CreateFile).unwrap();
    let mut missing_destination =
        Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).unwrap();
    missing_destination.operation = Operation::CreateFile;
    missing_destination.operands.clear();
    missing_destination.incoming_name = Some("new".into());
    let mut unexpected_target = named(&app, Operation::Mkdir, "new");
    unexpected_target.operation = Operation::Delete;
    unexpected_target.operands.clone_from(&app.panes[0].entries);
    for (plan, detail) in [
        (missing_name, "Enter one SFTP filename"),
        (
            missing_destination,
            "Missing approved SFTP mutation destination",
        ),
        (
            unexpected_target,
            "SFTP mutation does not accept a destination name",
        ),
        (
            Plan::create_file("local".into()),
            "Missing approved SFTP mutation root",
        ),
    ] {
        let Err(error) = plan.approve_sftp_mutation(&pool) else {
            panic!("unexpected mutation approval");
        };
        assert_eq!(error.to_string(), detail);
    }
}

#[test]
fn forged_native_operand_cannot_acquire_a_remote_mutation_claim() {
    let app = app();
    let mut plan = Plan::capture_sftp_mutation(&app.panes[0], Operation::Delete).unwrap();
    let directory = tempfile::tempdir().unwrap();
    plan.operands = vec![crate::fs::inspect(directory.path())];
    let mut coordinator = Coordinator::default();
    let error = coordinator.acquire(1, &plan).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Standalone SFTP operation requires listed SFTP operands"
    );
    assert_eq!(coordinator.active(), 0);
    assert!(
        Plan::mkdir(directory.path().into())
            .sftp_mutation_target()
            .is_err()
    );
}

#[test]
fn capture_refuses_a_noncanonical_sftp_listing_root() {
    let mut app = app();
    install(
        &mut app,
        Endpoint::parse("fixture@host").unwrap(),
        identity(),
        b"/root/../other",
    );
    let error = Plan::capture_sftp_mutation(&app.panes[0], Operation::Mkdir).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(error.to_string().contains("valid components"));
}

#[cfg(windows)]
#[test]
fn windows_nonunicode_names_cannot_be_used_as_sftp_components() {
    use std::os::windows::ffi::OsStringExt;

    let mut plan = named(&app(), Operation::Mkdir, "new");
    plan.incoming_name = Some(std::ffi::OsString::from_wide(&[0xd800]));
    let error = plan.validate_sftp_mutation().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "Native filename is not Unicode");
}
