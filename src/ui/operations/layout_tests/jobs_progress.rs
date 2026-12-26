use super::super::{jobs, jobs_summary};
use super::{Theme, jobs_app};
use crate::operations::Stage;

const STAGES: [(Stage, &str); 6] = [
    (Stage::Transferring, "Transferring"),
    (Stage::Verifying, "Verifying"),
    (Stage::Publishing, "Publishing"),
    (Stage::Verified, "Verified"),
    (Stage::Committed, "Committed"),
    (Stage::Removing, "Removing source"),
];

#[test]
fn jobs_summary_and_evidence_show_sftp_progress_without_losing_remote_identity() {
    use crate::{
        operations::{Event, JobState, OperationPath, SftpPath, Update},
        ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint},
    };

    let mut app = jobs_app();
    let job = &mut app.operations.history[0];
    job.state = JobState::Running;
    job.record = None;
    let source = SftpPath::new(
        Endpoint::parse("user@fixture").unwrap(),
        FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
            authentication: Authentication::Password,
        },
        b"/remote/report-\xff",
    )
    .unwrap();
    let destination = app.relative_path_base.join("received");
    let mut controller = crate::input::Controller::new(
        app,
        crate::input::Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    for (stage, label) in STAGES {
        controller.complete_operation(Update::Progress {
            id: 1,
            event: Event::Progress {
                source: OperationPath::Sftp(source.clone()).into(),
                destination: OperationPath::Local(destination.clone()).into(),
                stage,
                bytes: 42,
                estimate: (stage == Stage::Transferring).then_some(
                    crate::operations::TransferEstimate {
                        bytes_per_second: 2048.0,
                        seconds_remaining: 7.0,
                    },
                ),
            },
        });
        assert_progress_rows(&controller.app, &destination, label);
    }
    assert_eq!(
        controller.app.operations.history[0].state,
        JobState::Running
    );
    assert!(controller.app.operations.history[0].record.is_none());
}

fn assert_progress_rows(app: &crate::app::App, destination: &std::path::Path, label: &str) {
    let summary = jobs_summary::summary(app, 120);
    assert!(summary.iter().any(|row| {
        row.text
            .contains(&format!("{label} · 42 current-file bytes"))
    }));
    if label == "Transferring" {
        assert!(summary.iter().any(
            |row| row.text.contains("bytes acknowledged") && row.text.contains("7s remaining")
        ));
    }
    let evidence = jobs::details(app);
    assert!(evidence.iter().any(|row| {
        row.text
            .contains("sftp://user@fixture:22/remote/report-%FF")
            && row
                .text
                .contains(&format!("Last observed stage: {label} ·"))
            && row.text.contains("42 current-file bytes")
    }));
    let theme = Theme::new(colored_text::ColorLevel::NoColor);
    assert!(evidence.iter().any(|row| {
        row.line(120, &theme).to_string()
            == format!("Current destination: {}", destination.display())
    }));
}
