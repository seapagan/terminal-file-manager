use super::Severity;
use crate::operations::{Job, JobState, Operation, Outcome};

/// Concise display copy is separate from the retained diagnostic text.
pub struct Presentation {
    pub title: String,
    pub message: String,
}

impl Presentation {
    pub(super) fn application(text: &str, severity: Severity) -> Self {
        let summary = text
            .strip_prefix("Pane 1: ")
            .or_else(|| text.strip_prefix("Pane 2: "))
            .unwrap_or(text);
        Self {
            title: severity.label().into(),
            message: readable(summary),
        }
    }

    pub(super) fn job(job: &Job) -> Self {
        let action = action(job.plan.operation);
        let title = match job.state {
            JobState::Completed => success_title(job.plan.operation),
            JobState::Critical => "CRITICAL safety incident".into(),
            JobState::Unknown => "Outcome unknown".into(),
            JobState::Partial => format!("{action} partially complete"),
            JobState::Cancelled => format!("{action} cancelled"),
            JobState::Skipped => format!("{action} skipped"),
            _ => format!("{action} failed"),
        };
        let name = target(job);
        let message = match job.state {
            JobState::Completed => success(job, name),
            JobState::Critical => {
                "OS reported permanent deletion during Trash. Stop and report.".into()
            }
            JobState::Unknown => unknown(job).into(),
            _ => failure(job, &name),
        };
        Self { title, message }
    }
}

fn unknown(job: &Job) -> &'static str {
    let sftp_only = job.record.as_ref().is_some_and(|record| {
        record.reconcilable()
            && record.entries.iter().all(|entry| {
                entry.outcome != Outcome::OutcomeUnknown
                    || entry
                        .recovery
                        .as_ref()
                        .is_some_and(crate::operations::Recovery::allows_sftp_exit)
            })
    });
    if sftp_only {
        "Retry blocked. Inspect Jobs evidence. If only SFTP outcomes remain unknown after checks, confirm exit with a recovery report."
    } else {
        "Inspect Jobs evidence. Safe exit and retry remain blocked."
    }
}

fn success_title(operation: Operation) -> String {
    match operation {
        Operation::Trash | Operation::Delete => "Success".into(),
        _ => format!("{} complete", action(operation)),
    }
}

fn success(job: &Job, name: String) -> String {
    #[cfg(any(windows, test))]
    if job.plan.operation == Operation::Trash
        && job.record.as_ref().is_some_and(|record| {
            record
                .entries
                .iter()
                .any(|entry| entry.outcome == Outcome::PermanentlyDeleted)
        })
    {
        return job.presentation().counts.clone();
    }
    let ending = match job.plan.operation {
        Operation::Trash => "sent to Trash",
        Operation::Delete => "permanently deleted",
        Operation::Rename => return renamed(job, name),
        Operation::Copy | Operation::Move => {
            let name = job
                .plan
                .incoming_name
                .as_deref()
                .filter(|_| job.plan.operands.len() == 1)
                .map_or(name, |name| display_name(std::path::Path::new(name)));
            return job.plan.destination.as_deref().map_or_else(
                || name.clone(),
                |destination| format!("{name} to {}", display_name(destination)),
            );
        }
        _ => return name,
    };
    let name = if job.plan.operands.len() > 1 {
        format!("{} items", job.plan.operands.len())
    } else {
        name
    };
    format!("{name} {ending}")
}

fn renamed(job: &Job, original: String) -> String {
    if let Some(crate::operations::OperationPath::Sftp(path)) = job
        .record
        .as_ref()
        .and_then(|record| record.entries.first())
        .and_then(|entry| entry.destination.as_ref())
    {
        return remote_name(path.filename());
    }
    job.plan
        .destination
        .as_deref()
        .map_or_else(|| incoming_name(job).unwrap_or(original), display_name)
}

fn action(operation: Operation) -> &'static str {
    match operation {
        Operation::Copy => "Copy",
        Operation::Move => "Move",
        Operation::Mkdir => "Create directory",
        Operation::CreateFile => "Create file",
        Operation::Rename => "Rename",
        Operation::Trash => "Trash",
        Operation::Delete => "Permanent delete",
        Operation::Permissions(_) | Operation::ReadOnly(_) => "Update permissions",
    }
}

fn target(job: &Job) -> String {
    if job.plan.operands.len() > 1 {
        return format!("{} selected entries", job.plan.operands.len());
    }
    if job.plan.operation.creates_entry() {
        return job
            .plan
            .destination
            .as_deref()
            .map_or_else(|| incoming_name(job).unwrap_or_default(), display_name);
    }
    let Some(entry) = job.plan.operands.first() else {
        return String::new();
    };
    if let Some(raw) = entry.remote_name() {
        return remote_name(raw);
    }
    entry
        .native_path()
        .map_or_else(String::new, |path| display_name(path))
}

fn incoming_name(job: &Job) -> Option<String> {
    job.plan
        .incoming_name
        .as_deref()
        .map(|name| remote_name(name.as_encoded_bytes()))
}

fn remote_name(raw: &[u8]) -> String {
    let name = str::from_utf8(raw).map_or_else(
        |_| std::borrow::Cow::Owned(raw.escape_ascii().to_string()),
        std::borrow::Cow::Borrowed,
    );
    format!("“{name}”")
}

fn display_name(path: &std::path::Path) -> String {
    format!(
        "“{}”",
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
    )
}

fn failure(job: &Job, name: &str) -> String {
    let failed = job.record.as_ref().and_then(|record| {
        record
            .entries
            .iter()
            .find(|entry| !entry.outcome.successful() && entry.outcome != Outcome::Skipped)
    });
    let detail = failed.map_or("Inspect Jobs for the result.", |entry| {
        entry.detail.as_str()
    });
    let name = failed
        .filter(|_| !job.plan.operation.creates_entry())
        .map_or_else(
            || name.to_owned(),
            |entry| {
                entry
                    .source
                    .as_local()
                    .map_or_else(|| entry.source.to_string(), display_name)
            },
        );
    let directory = failed.is_some_and(|entry| entry.kind == crate::fs::EntryKind::Directory);
    if let Some(message) = overlap_message(job.plan.operation, &name, detail, directory) {
        return message;
    }
    let reason = readable(detail);
    if reason == "Source and destination are the same." {
        format!("{name}: choose a different destination.")
    } else if reason == "An entry already exists." {
        format!("{name} already exists. Choose a different name.")
    } else if reason == "Permission denied." {
        format!("Permission denied for {name}.")
    } else {
        format!("{name}: {reason}")
    }
}

fn overlap_message(
    operation: Operation,
    name: &str,
    detail: &str,
    directory: bool,
) -> Option<String> {
    let verb = match operation {
        Operation::Copy => "copy",
        Operation::Move => "move",
        _ => return None,
    };
    let relation = match detail {
        "Source and destination are the same."
        | "Source and destination are the same folder."
        | "Source and destination refer to the same item." => "onto itself",
        "Destination is inside the source folder." => "into one of its descendants",
        _ => return None,
    };
    let kind = if directory { "directory " } else { "" };
    Some(format!("Cannot {verb} {kind}{name} {relation}."))
}

fn readable(text: &str) -> String {
    let summary = without_os_code(text);
    match summary {
        "Source and destination are the same."
        | "Source and destination are the same folder."
        | "Source and destination refer to the same item." => {
            return "Source and destination are the same.".into();
        }
        "Permission denied" | "Access is denied." => return "Permission denied.".into(),
        "File exists"
        | "The file exists."
        | "Cannot create a file when that file already exists."
        | "Rename destination exists; choose a different name" => {
            return "An entry already exists.".into();
        }
        _ => {}
    }
    text.lines()
        .map(|line| {
            let line = without_os_code(line);
            line.split_whitespace()
                .map(|word| {
                    if word.starts_with('/') || word.as_bytes().get(1..3) == Some(b":\\") {
                        word.rsplit(['/', '\\']).next().unwrap_or(word)
                    } else {
                        word
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn without_os_code(text: &str) -> &str {
    text.rsplit_once(" (os error ")
        .filter(|(_, code)| {
            code.strip_suffix(')')
                .is_some_and(|code| code.parse::<i32>().is_ok())
        })
        .map_or(text, |(message, _)| message)
}

pub(super) fn job_key(job: &Job) -> String {
    if job.state != JobState::Failed {
        return format!("protected job {}", job.id);
    }
    let entries = job.record.as_ref().map(|record| {
        record
            .entries
            .iter()
            .map(|entry| {
                (
                    &entry.source,
                    &entry.destination,
                    entry.outcome,
                    &entry.detail,
                )
            })
            .collect::<Vec<_>>()
    });
    format!(
        "{:?}:{:?}:{:?}:{:?}:{entries:?}",
        job.plan.operation, job.state, job.plan.destination, job.plan.incoming_name
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_and_windows_collision_text_share_plain_language() {
        for detail in [
            "File exists (os error 17)",
            "The file exists. (os error 80)",
            "Cannot create a file when that file already exists. (os error 183)",
        ] {
            assert_eq!(readable(detail), "An entry already exists.");
        }
    }
}

#[cfg(test)]
#[path = "presentation_review_tests.rs"]
mod review_tests;
