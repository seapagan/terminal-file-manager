use super::super::{jobs, jobs_summary};
use super::{Theme, jobs_app};

#[test]
fn jobs_summary_and_evidence_show_sftp_progress_without_losing_remote_identity() {
    use crate::{
        operations::{Event, JobState, OperationPath, SftpPath, Stage, Update},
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
    for (stage, label) in [
        (Stage::Reading, "Reading"),
        (Stage::Verified, "Verified"),
        (Stage::Committed, "Committed"),
        (Stage::Removing, "Removing source"),
    ] {
        controller.complete_operation(Update::Progress {
            id: 1,
            event: Event::SftpProgress {
                source: OperationPath::Sftp(source.clone()),
                destination: destination.clone().into(),
                stage,
                bytes: 42,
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
