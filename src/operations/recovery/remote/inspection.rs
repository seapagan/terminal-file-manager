use super::sftp_recovery_pending;
use crate::{
    operations::{EntryResult, OperationPath, Record, Recovery},
    workers::Connection,
};
use std::{
    fmt, fs, io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

/// Latest read-only observations for the paths retained on this entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryInspection {
    pub(crate) source: PathState,
    pub(crate) destination: Option<PathState>,
    pub(crate) stage: Option<PathState>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PathState {
    Present(&'static str, Option<u64>),
    Absent,
    AccessUnavailable,
    Failed(io::ErrorKind),
    TimedOut,
    DeadlineReached,
}

impl fmt::Display for PathState {
    fn fmt(&self, text: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Present(kind, Some(bytes)) => write!(text, "present ({kind}, {bytes} bytes)"),
            Self::Present(kind, None) => write!(text, "present ({kind})"),
            Self::Absent => text.write_str("absent when inspected"),
            Self::AccessUnavailable => text.write_str("trusted access unavailable"),
            Self::Failed(kind) => write!(text, "inspection failed ({kind})"),
            Self::TimedOut => text.write_str("inspection timed out"),
            Self::DeadlineReached => text.write_str("deadline reached before inspection"),
        }
    }
}

impl RecoveryInspection {
    pub(super) fn visit<E>(
        &self,
        visit: &mut impl FnMut(&'static str, String) -> Result<(), E>,
    ) -> Result<(), E> {
        visit("Source observation", self.source.to_string())?;
        if let Some(destination) = &self.destination {
            visit("Destination observation", destination.to_string())?;
        }
        if let Some(stage) = &self.stage {
            visit("Stage observation", stage.to_string())?;
        }
        Ok(())
    }
}

pub(in crate::operations) async fn inspect_sftp(
    record: &mut Record,
    leases: &[Arc<Connection>],
    cancel: &AtomicBool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    for entry in record
        .entries
        .iter_mut()
        .filter(|entry| sftp_recovery_pending(entry))
    {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            break;
        }
        entry.inspection = Some(Box::new(inspect_entry(entry, leases, deadline).await));
    }
}

async fn inspect_entry(
    entry: &EntryResult,
    leases: &[Arc<Connection>],
    deadline: Instant,
) -> RecoveryInspection {
    let stage = match entry.recovery.as_ref() {
        Some(Recovery::AbandonedDownload { root, .. }) => Some(&OperationPath::Local(root.clone())),
        recovery => recovery
            .and_then(Recovery::sftp_stage)
            .and_then(|evidence| evidence.stage.as_ref()),
    };
    RecoveryInspection {
        stage: inspect_path(stage, leases, deadline).await,
        source: inspect_path(Some(&entry.source), leases, deadline)
            .await
            .expect("recorded source"),
        destination: inspect_path(entry.destination.as_ref(), leases, deadline).await,
    }
}

async fn inspect_path(
    path: Option<&OperationPath>,
    leases: &[Arc<Connection>],
    deadline: Instant,
) -> Option<PathState> {
    let path = path?;
    if Instant::now() >= deadline {
        return Some(PathState::DeadlineReached);
    }
    Some(
        timeout_at(deadline, observe(path, leases))
            .await
            .unwrap_or(PathState::TimedOut),
    )
}

async fn observe(path: &OperationPath, leases: &[Arc<Connection>]) -> PathState {
    let result = match path {
        OperationPath::Local(path) => observe_native(path),
        OperationPath::Sftp(path) => {
            let Some(session) = leases.iter().find(|lease| path.matches_connection(lease)) else {
                return PathState::AccessUnavailable;
            };
            session.lstat_sftp(path.as_bytes()).await.map(observed_sftp)
        }
    };
    match result {
        Ok(state) => state,
        Err(error) if error.kind() == io::ErrorKind::NotFound => PathState::Absent,
        Err(error) => PathState::Failed(error.kind()),
    }
}

fn observe_native(path: &std::path::Path) -> io::Result<PathState> {
    let attrs = fs::symlink_metadata(path)?;
    let kind = attrs.file_type();
    let label = if kind.is_dir() {
        "directory"
    } else if kind.is_symlink() {
        "symlink"
    } else if kind.is_file() {
        "file"
    } else {
        "special entry"
    };
    Ok(PathState::Present(
        label,
        kind.is_file().then_some(attrs.len()),
    ))
}

fn observed_sftp(attrs: russh_sftp::protocol::FileAttributes) -> PathState {
    use russh_sftp::protocol::FileType;
    let label = match attrs.file_type() {
        FileType::Dir => "directory",
        FileType::Symlink => "symlink",
        FileType::File => "file",
        _ => "other entry",
    };
    PathState::Present(label, attrs.size)
}
