use super::*;
use crate::operations::{Options, Plan};
use std::time::SystemTime;

fn completed(operation: Operation, count: usize) -> (tempfile::TempDir, Job) {
    let root = tempfile::tempdir().unwrap();
    let mut plan = Plan::mkdir(root.path().join("destination"));
    plan.operation = operation;
    for index in 0..count {
        let path = root.path().join(format!("source-{index}"));
        std::fs::write(&path, "data").unwrap();
        plan.operands.push(crate::fs::inspect(&path));
    }
    let job = Job {
        presentation: None,
        retry_eligible: false,
        id: 1,
        plan,
        options: Options::default(),
        state: JobState::Completed,
        record: None,
        progress: None,
        started: SystemTime::UNIX_EPOCH,
        finished: Some(SystemTime::UNIX_EPOCH),
        retry_of: None,
    };
    (root, job)
}

#[test]
fn rename_success_identifies_resulting_name() {
    let (_root, job) = completed(Operation::Rename, 1);
    assert_eq!(Presentation::job(&job).message, "“destination”");
}

#[test]
fn transfer_success_identifies_destination_and_scope() {
    for operation in [Operation::Copy, Operation::Move] {
        let (_root, mut job) = completed(operation, 1);
        assert_eq!(
            Presentation::job(&job).message,
            "“source-0” to “destination”"
        );
        job.plan.incoming_name = Some("renamed".into());
        assert_eq!(
            Presentation::job(&job).message,
            "“renamed” to “destination”"
        );
        let (_root, job) = completed(operation, 2);
        assert_eq!(
            Presentation::job(&job).message,
            "2 selected entries to “destination”"
        );
    }
}

#[test]
fn permissions_and_destructive_success_keep_source_scope() {
    for operation in [Operation::Permissions(0o600), Operation::ReadOnly(true)] {
        let (_root, job) = completed(operation, 1);
        assert_eq!(Presentation::job(&job).message, "“source-0”");
    }
    for (operation, ending) in [
        (Operation::Trash, "sent to Trash"),
        (Operation::Delete, "permanently deleted"),
    ] {
        let (_root, job) = completed(operation, 1);
        assert_eq!(
            Presentation::job(&job).message,
            format!("“source-0” {ending}")
        );
        let (_root, job) = completed(operation, 2);
        assert_eq!(Presentation::job(&job).message, format!("2 items {ending}"));
    }
}

#[test]
fn trash_summary_counts_recycled_permanent_and_mixed_outcomes() {
    use crate::operations::Decision;
    let (_root, mut job) = completed(Operation::Trash, 2);
    let record = crate::operations::execute(&job.plan, Options::default(), &true.into(), |_| {
        Decision::Skip
    });
    for (outcomes, expected) in [
        (
            vec![Outcome::Completed],
            "Job 1: 1 entry trashed (native top-level acknowledgements)",
        ),
        (
            vec![Outcome::PermanentlyDeleted],
            "Job 1: 1 permanently deleted (irreversible)",
        ),
        (
            vec![Outcome::Completed, Outcome::Completed],
            "Job 1: 2 entries trashed (native top-level acknowledgements)",
        ),
        (
            vec![Outcome::PermanentlyDeleted, Outcome::PermanentlyDeleted],
            "Job 1: 2 permanently deleted (irreversible)",
        ),
        (
            vec![Outcome::Completed, Outcome::PermanentlyDeleted],
            "Job 1: 1 entry trashed (native top-level acknowledgements); 1 permanently deleted (irreversible)",
        ),
    ] {
        let mut record = record.clone();
        record.entries.truncate(outcomes.len());
        for (entry, outcome) in record.entries.iter_mut().zip(outcomes) {
            entry.outcome = outcome;
        }
        job.finish(record, SystemTime::UNIX_EPOCH);
        assert_eq!(crate::operations::summary(&job), expected);
    }
}

#[test]
fn permanent_trash_success_is_distinct_and_never_retried() {
    use crate::operations::Decision;
    let (_root, mut job) = completed(Operation::Trash, 2);
    let mut record =
        crate::operations::execute(&job.plan, Options::default(), &true.into(), |_| {
            Decision::Skip
        });
    record.entries[0].outcome = Outcome::PermanentlyDeleted;
    record.entries[1].outcome = Outcome::Completed;
    job.finish(record.clone(), SystemTime::UNIX_EPOCH);
    assert_eq!(job.state, JobState::Completed);
    assert!(!job.can_retry());
    assert!(!job.can_reconcile());
    assert!(!record.unresolved());
    assert!(!record.incident());
    assert!(record.failure_groups().is_empty());
    assert_eq!(job.presentation().all_completed, None);
    let notice = Presentation::job(&job);
    assert_eq!(notice.title, "Success");
    assert!(
        notice.message.contains("1 entry trashed"),
        "{}",
        notice.message
    );
    assert!(
        notice
            .message
            .contains("1 permanently deleted (irreversible)")
    );
    record.entries[1].outcome = Outcome::Failed;
    job.finish(record.clone(), SystemTime::UNIX_EPOCH);
    assert_eq!(job.state, JobState::Partial);
    let retry = job.plan.retry(&record).unwrap();
    assert_eq!(retry.operands.len(), 1);
    assert_eq!(
        retry.operands[0].local_path().as_path(),
        record.entries[1].source.as_local().unwrap()
    );
    record.entries[1].outcome = Outcome::PermanentlyDeleted;
    job.finish(record, SystemTime::UNIX_EPOCH);
    assert!(!Presentation::job(&job).message.contains("sent to Trash"));
}

#[test]
fn diagnostic_rewriting_preserves_error_meaning() {
    for (detail, expected) in [
        ("Is a directory (os error 21)", "Is a directory"),
        (
            "Source and destination have incompatible types.",
            "Source and destination have incompatible types.",
        ),
        (
            "File exists but cannot be inspected",
            "File exists but cannot be inspected",
        ),
        (
            "Permission denied while reading metadata",
            "Permission denied while reading metadata",
        ),
        (
            "Cannot copy /one/source to /two/target",
            "Cannot copy source to target",
        ),
        (
            r"Cannot copy C:\one\source to D:\two\target",
            "Cannot copy source to target",
        ),
        (
            "Failed (os error 21) while inspecting",
            "Failed (os error 21) while inspecting",
        ),
    ] {
        assert_eq!(readable(detail), expected);
    }
}

#[test]
fn known_self_target_and_access_errors_remain_concise() {
    for detail in [
        "Source and destination are the same.",
        "Source and destination are the same folder.",
        "Source and destination refer to the same item.",
    ] {
        assert_eq!(readable(detail), "Source and destination are the same.");
    }
    assert_eq!(
        readable("Access is denied. (os error 5)"),
        "Permission denied."
    );
}

#[test]
fn remote_download_success_escapes_the_exact_source_name() {
    let (_root, mut job) = completed(Operation::Copy, 1);
    job.plan.operands[0] = crate::fs::Entry::from_sftp_metadata(
        b"/remote/item-\xff".as_slice().into(),
        b"item-\xff".as_slice().into(),
        Default::default(),
        0,
    );
    assert_eq!(
        Presentation::job(&job).message,
        r"“item-\xff” to “destination”"
    );
}

fn remote_named_job(operation: Operation) -> Job {
    use crate::ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint};
    let (root, mut job) = completed(operation, 0);
    let mut app = crate::app::App::new(root.path().into());
    app.install_sftp(
        0,
        "/remote".into(),
        std::iter::empty(),
        Endpoint::parse("user@fixture").unwrap(),
        FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: Authentication::Password,
        },
    );
    let pane = &mut app.panes[0];
    pane.entries.push(crate::fs::Entry::from_sftp_metadata(
        "/remote/old".into(),
        "old".into(),
        Default::default(),
        0,
    ));
    pane.refilter();
    pane.select_all();
    job.plan = Plan::capture_sftp_mutation(pane, operation).unwrap();
    job.plan.incoming_name = Some(r"new\literal".into());
    job
}

fn disconnected(job: &Job) -> crate::operations::Record {
    crate::operations::execute(&job.plan, job.options, &false.into(), |_| {
        panic!("unexpected prompt")
    })
}

#[test]
fn remote_creation_names_the_approved_component_on_success_and_failure() {
    for operation in [Operation::CreateFile, Operation::Mkdir] {
        let mut job = remote_named_job(operation);
        assert_eq!(Presentation::job(&job).message, r"“new\literal”");
        job.finish(disconnected(&job), job.started);
        assert_eq!(job.state, JobState::Failed);
        assert!(
            Presentation::job(&job)
                .message
                .starts_with(r"“new\literal”:")
        );
    }
}

#[test]
fn remote_rename_prefers_the_recorded_final_leaf_over_the_incoming_name() {
    use crate::operations::OperationPath;
    let mut job = remote_named_job(Operation::Rename);
    assert_eq!(Presentation::job(&job).message, r"“new\literal”");
    let mut record = disconnected(&job);
    job.finish(record.clone(), job.started);
    assert!(Presentation::job(&job).message.contains("/remote/old"));
    let entry = &mut record.entries[0];
    entry.destination = Some(OperationPath::Sftp(remote_path(
        b"/remote/new (copy 1)-\xff",
    )));
    entry.outcome = Outcome::Completed;
    entry.detail.clear();
    entry.destination_committed = true;
    job.finish(record, job.started);
    assert_eq!(Presentation::job(&job).message, r"“new (copy 1)-\xff”");
}

fn remote_path(raw: &[u8]) -> crate::operations::SftpPath {
    use crate::ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint};
    crate::operations::SftpPath::new(
        Endpoint::parse("user@fixture").unwrap(),
        FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

#[test]
fn remote_failure_identifies_the_failed_operand_by_endpoint_and_protocol_path() {
    use crate::operations::{EntryResult, Record};
    let (_root, mut job) = completed(Operation::Move, 2);
    let source = remote_path(b"/remote/item-\xff");
    job.state = JobState::Failed;
    job.record = Some(
        Record {
            entries: vec![EntryResult {
                source: crate::operations::OperationPath::Sftp(source),
                destination: None,
                kind: crate::fs::EntryKind::File,
                outcome: Outcome::Failed,
                bytes: 0,
                checksum_verified: false,
                destination_committed: false,
                created_directory: false,
                retry_directory: None,
                inspection: None,
                detail: "Permission denied".into(),
                trash: None,
                recovery: None,
            }],
        }
        .into(),
    );
    let presentation = Presentation::job(&job);
    assert_eq!(presentation.title, "Move failed");
    assert_eq!(
        presentation.message,
        "Permission denied for sftp://user@fixture:22/remote/item-%FF."
    );
}

#[test]
fn unknown_sftp_exit_guidance_preserves_native_exit_block() {
    use crate::operations::{Decision, Recovery, SftpRecovery, SftpRecoveryPhase};

    let (_root, mut job) = completed(Operation::Copy, 2);
    let mut record =
        crate::operations::execute(&job.plan, Options::default(), &true.into(), |_| {
            Decision::Skip
        });
    record.entries[0].outcome = Outcome::OutcomeUnknown;
    record.entries[0].recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
        receipt: Default::default(),
        stage: None,
        phase: SftpRecoveryPhase::SourceRemoval,
        last_acknowledged: Some(SftpRecoveryPhase::Publication),
        writer: crate::ssh::SftpWriterState::Closed,
        acknowledged_bytes: 4,
    })));
    job.finish(record.clone(), job.started);
    let notice = Presentation::job(&job);
    assert_eq!(notice.title, "Outcome unknown");
    assert!(notice.message.contains("Retry blocked"));
    assert!(notice.message.contains(
        "If only SFTP outcomes remain unknown after checks, confirm exit with a recovery report"
    ));

    let mut native = record.entries[0].clone();
    native.source = job.plan.operands[1].local_path().clone().into();
    native.recovery = None;
    record.entries.push(native);
    job.finish(record, job.started);
    assert!(
        Presentation::job(&job)
            .message
            .contains("Safe exit and retry remain blocked")
    );
}
