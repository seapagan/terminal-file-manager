use super::{
    content::Row,
    jobs::{outcome, stage_name, state, state_role},
};
use crate::{
    app::App,
    color::Role,
    operations::{Event, Job, JobState, Outcome, Stage},
};

pub(super) fn safety(app: &App) -> Vec<Row> {
    let Some(job) = app.operations.history.get(app.operations.cursor) else {
        return Vec::new();
    };
    let (message, action) = match job.state {
        JobState::Critical => (
            "CRITICAL: stop and report",
            "e Evidence; acknowledgment cannot restore data",
        ),
        JobState::Unknown if job.plan.approved_sftp_route().is_some() => (
            "UNKNOWN: retry blocked",
            "e Evidence · x Inspect recovery paths",
        ),
        JobState::Unknown => (
            "UNKNOWN: safe exit/retry blocked",
            "Inspect e Evidence; exit remains blocked",
        ),
        JobState::Partial => (
            "Partial result; sources may remain",
            "e Evidence: inspect incomplete work before retry",
        ),
        JobState::Failed => (
            "Failed entries",
            "e Evidence: correct the cause before retry",
        ),
        JobState::Skipped => ("Skipped entries", "e Evidence: inspect before retry"),
        JobState::Cancelled => (
            "Cancelled; some work may have completed",
            "e Evidence: inspect results and retained sources",
        ),
        _ => (
            "Up/Down jobs · PageUp/PageDown details",
            "evidence is session only",
        ),
    };
    vec![
        Row::styled(message, state_role(job.state)).single_line(),
        Row::styled(action, state_role(job.state)).single_line(),
    ]
}

pub(super) fn summary(app: &App, width: u16) -> Vec<Row> {
    let mut rows = Vec::new();
    if let Some(error) = &app.operations.last_error {
        rows.push(Row::styled(
            format!("Latest request not started: {error}"),
            Role::Error,
        ));
    }
    let Some(job) = app.operations.history.get(app.operations.cursor) else {
        rows.push(Row::plain("No jobs this session."));
        return rows;
    };
    let summary = job.presentation();
    rows.push(Row::styled(heading(job, &summary), state_role(job.state)));
    rows.extend(result_rows(job, &summary));
    let root = super::content::native_root(&job.plan.operands);
    let (from, to) = job.plan.sftp_transfer_roots();
    if let Some(source) = from {
        rows.push(Row::styled(format!("From: {source}"), Role::Label).single_line());
    } else if let Some(root) = &root {
        rows.push(path_row("From", root, width));
    }
    if let Some((route, _)) = job.plan.approved_sftp_route() {
        rows.push(Row::key_value("Route", super::jobs::route_name(route)));
        rows.extend(
            super::jobs::standalone_creation(&job.plan)
                .into_iter()
                .flatten(),
        );
    }
    if let Some(destination) = to {
        rows.push(Row::styled(format!("To: {destination}"), Role::Label).single_line());
    } else if job.plan.operation != crate::operations::Operation::Trash
        && let Some(destination) = &job.plan.destination
    {
        rows.push(path_row("To", destination, width));
    }
    rows.extend(operand_rows(job, &summary.roots, root.as_deref()));
    rows.extend(progress(job));
    rows
}

fn result_rows(job: &Job, summary: &crate::operations::JobSummary) -> Vec<Row> {
    if job.active() && job.record.is_some() {
        return vec![Row::styled(
            format!("Previous result (e Evidence): {}", summary.counts),
            Role::Warning,
        )];
    }
    let mut rows = Vec::new();
    rows.extend(summary.groups.iter().map(|(kind, detail, count)| {
        Row::styled(
            format!("{count} {}: {detail}", outcome(*kind).to_lowercase()),
            if matches!(
                kind,
                Outcome::Failed | Outcome::Changed | Outcome::SafetyIncident
            ) {
                Role::Error
            } else {
                Role::Warning
            },
        )
        .single_line()
    }));
    if summary.sftp_stage_pending && job.state != JobState::Unknown {
        rows.push(
            Row::styled("Stage cleanup unconfirmed · e Evidence", Role::Warning).single_line(),
        );
    }
    if summary.omitted_groups > 0 {
        rows.push(
            Row::styled(
                format!("{} more cause groups — e Evidence", summary.omitted_groups),
                Role::Warning,
            )
            .single_line(),
        );
    }
    rows
}

fn heading(job: &Job, summary: &crate::operations::JobSummary) -> String {
    if job.active() || job.record.is_none() {
        return super::jobs::phase(job);
    }
    if let Some(count) = summary.all_completed {
        format!(
            "{count} {} {} · {}",
            if count == 1 { "entry" } else { "entries" },
            completed_verb(job.plan.operation),
            state(job.state)
        )
    } else {
        format!("{} · {}", summary.counts, state(job.state))
    }
}

fn path_row(label: &str, path: &std::path::Path, width: u16) -> Row {
    Row::styled(
        format!(
            "{label}: {}",
            crate::ui::path_title::shorten(
                path,
                usize::from(width).saturating_sub(label.len() + 2)
            )
        ),
        Role::Label,
    )
    .single_line()
}

fn operand_rows(
    job: &Job,
    results: &[Option<Outcome>],
    root: Option<&std::path::Path>,
) -> Vec<Row> {
    job.plan
        .operands
        .iter()
        .zip(results)
        .map(|(operand, result)| {
            let mut row = super::content::operand_row(operand, root);
            let (cue, role) = operand_status(job, *result);
            row.role = role;
            row.file_status(cue)
        })
        .collect()
}

fn operand_status(job: &Job, result: Option<Outcome>) -> (&'static str, Role) {
    // A retained record belongs to the previous result while reconciliation is active.
    if job.active() {
        return (state(job.state), Role::Value);
    }
    match result {
        Some(Outcome::Completed) => ("Done", Role::Status),
        #[cfg(any(windows, test))]
        Some(Outcome::PermanentlyDeleted) => ("Deleted", Role::Status),
        Some(Outcome::Failed) => ("Failed", Role::Error),
        Some(Outcome::SafetyIncident) => ("CRITICAL", Role::Error),
        Some(Outcome::Changed) => ("Changed", Role::Warning),
        Some(Outcome::Skipped) => ("Skipped", Role::Warning),
        Some(Outcome::Cancelled) => ("Cancel", Role::Warning),
        Some(Outcome::CopiedSourceRetained) => ("Retained", Role::Warning),
        Some(Outcome::OutcomeUnknown) => ("Unknown", Role::Warning),
        None => ("Unrecorded", Role::Warning),
    }
}

fn completed_verb(operation: crate::operations::Operation) -> &'static str {
    use crate::operations::Operation::*;
    match operation {
        Trash => "trashed",
        Delete => "permanently deleted",
        Copy => "copied",
        Move => "moved",
        Rename => "renamed",
        Mkdir | CreateFile => "created",
        _ => "updated",
    }
}

fn progress(job: &Job) -> Vec<Row> {
    let Some(Event::Progress {
        source,
        destination,
        stage,
        bytes,
        estimate,
    }) = &job.progress
    else {
        return Vec::new();
    };
    if !job.active() {
        return Vec::new();
    }
    let observed = if source.as_local().is_some() && destination.as_local().is_some() {
        "(not verified)"
    } else {
        "observed"
    };
    vec![Row::plain(format!(
        "Last observed: {} · {}",
        stage_name(*stage),
        progress_bytes(*stage, *bytes, *estimate, observed),
    ))]
}

pub(super) fn progress_bytes(
    stage: Stage,
    bytes: u64,
    estimate: Option<crate::operations::TransferEstimate>,
    observed: &str,
) -> String {
    let detail = if stage == Stage::Transferring {
        "acknowledged"
    } else {
        observed
    };
    let mut text = format!("{bytes} current-file bytes {detail}");
    if let Some(estimate) = estimate {
        use std::fmt::Write as _;
        let rate = crate::ui::listing::size(Some(estimate.bytes_per_second as u64));
        let _ = write!(
            text,
            " · {rate}/s · {:.0}s remaining",
            estimate.seconds_remaining.ceil()
        );
    }
    text
}

pub(super) fn footer(
    app: &App,
    area: ratatui::layout::Rect,
    hidden: &[(&'static str, crossterm::event::KeyCode)],
) -> Vec<Row> {
    let width = area.width;
    let mut rows = safety(app);
    if width < 30
        && let Some(job) = app.operations.history.get(app.operations.cursor)
        && job.state == JobState::Unknown
    {
        rows[0].text = if job.plan.approved_sftp_route().is_some() {
            "UNKNOWN: no retry".into()
        } else {
            "UNKNOWN: no r/exit".into()
        };
    }
    if hidden.is_empty() {
        return super::content::wrapped(rows, width);
    }
    let warning = app
        .operations
        .history
        .get(app.operations.cursor)
        .is_some_and(|job| {
            !matches!(
                job.state,
                JobState::Completed | JobState::Running | JobState::Queued
            )
        });
    rows.truncate(usize::from(warning));
    rows.extend(shortcut_rows(
        hidden,
        width,
        usize::from(area.height).saturating_sub(usize::from(warning)),
    ));
    super::content::wrapped(rows, width)
}

fn shortcut_rows(
    actions: &[(&'static str, crossterm::event::KeyCode)],
    width: u16,
    capacity: usize,
) -> Vec<Row> {
    use crate::ui::modal::{truncate, width as cells};
    if capacity == 0 {
        return Vec::new();
    }
    let mut lines = Vec::<String>::new();
    for (label, _) in actions {
        if let Some(last) = lines.last_mut() {
            let joined = format!("{last} · {label}");
            if cells(&joined) <= width {
                *last = joined;
                continue;
            }
            if lines.len() == capacity {
                let last = lines.last_mut().unwrap();
                *last = truncate(&format!("{last} · …"), width);
                break;
            }
        }
        lines.push(truncate(label, width));
    }
    lines
        .into_iter()
        .map(|text| Row::styled(text, Role::Key).single_line())
        .collect()
}
