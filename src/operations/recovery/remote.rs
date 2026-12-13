//! Secret-free SFTP exit reports and read-only reconciliation evidence.
use crate::operations::{EntryResult, Job, OperationPath, Outcome, Recovery, SftpPath};
use crate::ssh::SftpWriterState;
use std::{
    fmt::Write as _,
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
};

/// Last acknowledged phase and outstanding request of an SFTP mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SftpRecoveryPhase {
    StageCreation,
    StageWrite,
    StageClose,
    StageVerified,
    StageCleanup,
    Publication,
    NativeRename,
    SourceRemoval,
    DirectoryCreation,
    PermissionChange,
    PermanentDeletion,
    TrashStore,
    TrashMetadata,
    TrashRename,
    TrashCleanup,
}

/// Exact stage evidence for an unresolved operation. It confers no permission to delete.
#[derive(Clone, Debug)]
pub struct SftpRecovery {
    pub stage: Option<OperationPath>,
    pub phase: SftpRecoveryPhase,
    pub last_acknowledged: Option<SftpRecoveryPhase>,
    pub writer: SftpWriterState,
    pub acknowledged_bytes: u64,
}

impl SftpRecovery {
    pub(crate) fn path_label(&self) -> &'static str {
        match self.phase {
            SftpRecoveryPhase::TrashStore => "Trash directory",
            SftpRecoveryPhase::TrashMetadata | SftpRecoveryPhase::TrashRename => {
                "Recovery metadata"
            }
            _ => "Stage",
        }
    }

    /// Convert an upload failure into exact recovery evidence beside its approved target.
    ///
    /// # Errors
    /// Rejects a stage path outside the approved destination directory.
    pub fn from_stage_failure(
        destination: &SftpPath,
        failure: &crate::ssh::SftpStageFailure,
    ) -> io::Result<Option<Self>> {
        use SftpRecoveryPhase::{StageClose, StageCreation, StageWrite};
        let last_write_or_create = if failure.acknowledged_bytes == 0 {
            StageCreation
        } else {
            StageWrite
        };
        let (phase, last_acknowledged) = match failure.writer {
            SftpWriterState::Absent => return Ok(None),
            SftpWriterState::CreateUnconfirmed => (StageCreation, None),
            SftpWriterState::Open => (StageWrite, Some(last_write_or_create)),
            SftpWriterState::CloseUnconfirmed => (StageClose, Some(last_write_or_create)),
            SftpWriterState::Closed => (StageClose, Some(StageClose)),
            SftpWriterState::LinkCreated => (StageCreation, Some(StageCreation)),
        };
        Ok(Some(Self {
            stage: Some(OperationPath::Sftp(
                destination.raw_sibling(failure.path.as_bytes())?,
            )),
            phase,
            last_acknowledged,
            writer: failure.writer,
            acknowledged_bytes: failure.acknowledged_bytes,
        }))
    }

    /// Retain a lost publication acknowledgement under the original destination claim.
    ///
    /// # Errors
    /// Rejects a mismatched destination or stage path.
    pub fn from_publication_failure(
        destination: &SftpPath,
        failure: &crate::ssh::SftpPublicationFailure,
    ) -> io::Result<Option<Self>> {
        if failure.destination.as_bytes() != destination.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SFTP publication evidence belongs to a different destination",
            ));
        }
        if !matches!(
            failure.error,
            crate::ssh::SftpMutation::OutcomeUnknown { .. }
        ) {
            return Ok(None);
        }
        Ok(Some(Self {
            stage: Some(OperationPath::Sftp(
                destination.raw_sibling(failure.stage.as_bytes())?,
            )),
            phase: SftpRecoveryPhase::Publication,
            last_acknowledged: Some(SftpRecoveryPhase::StageVerified),
            writer: SftpWriterState::Closed,
            acknowledged_bytes: failure.verified_bytes,
        }))
    }
}

pub(crate) fn write_exit_report(config: &Path, history: &[Job]) -> io::Result<PathBuf> {
    let root = config
        .parent()
        .ok_or_else(|| io::Error::other("Recovery report directory unavailable"))?;
    let directory = root.join("recovery");
    prepare_directory(root, &directory)?;
    let mut private = tempfile::Builder::new()
        .prefix("sftp-exit-")
        .suffix(".txt")
        .tempfile_in(&directory)?;
    private.write_all(render(history).as_bytes())?;
    private.as_file().sync_all()?;
    private
        .keep()
        .map(|(_, path)| path)
        .map_err(|error| error.error)
}

fn prepare_directory(root: &Path, directory: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(directory)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(directory);
    match created {
        Ok(()) => {}
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && fs::symlink_metadata(directory)?.file_type().is_dir() => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

fn render(history: &[Job]) -> String {
    let mut text = String::from(
        "TFM SFTP recovery report v1\nSent requests may still complete. Inspect the listed paths before taking action.\n",
    );
    for job in history {
        let Some(record) = &job.record else {
            continue;
        };
        if !record
            .entries
            .iter()
            .any(|entry| matches!(entry.recovery.as_ref(), Some(Recovery::Sftp(_))))
        {
            continue;
        }
        writeln!(text, "\nJob {} ({:?})", job.id, job.plan.operation).expect("format report");
        for entry in &record.entries {
            render_entry(&mut text, entry);
        }
    }
    text
}

fn render_entry(text: &mut String, entry: &EntryResult) {
    writeln!(text, "  Outcome: {:?}", entry.outcome).expect("format outcome");
    render_path(text, "Source", &entry.source);
    if let Some(destination) = &entry.destination {
        render_path(text, "Destination", destination);
    }
    if let Some(Recovery::Sftp(evidence)) = entry.recovery.as_ref() {
        if let Some(stage) = &evidence.stage {
            render_path(text, evidence.path_label(), stage);
        }
        writeln!(
            text,
            "  Phase: {:?}; last acknowledged: {:?}; writer: {:?}; acknowledged bytes: {}",
            evidence.phase,
            evidence.last_acknowledged,
            evidence.writer,
            evidence.acknowledged_bytes
        )
        .expect("format evidence");
    }
}

fn render_path(text: &mut String, label: &str, path: &OperationPath) {
    match path {
        OperationPath::Local(path) => writeln!(text, "  {label}: {:?}", path.as_os_str()),
        OperationPath::Sftp(path) => writeln!(
            text,
            "  {label}: {} (host key {})",
            OperationPath::Sftp(path.clone()),
            path.host_fingerprint()
        ),
    }
    .expect("format path");
}

pub(in crate::operations) fn unresolved_sftp(entry: &EntryResult) -> bool {
    entry.outcome == Outcome::OutcomeUnknown
        && matches!(entry.recovery.as_ref(), Some(Recovery::Sftp(_)))
}

pub(in crate::operations) async fn inspect_sftp(
    record: &mut crate::operations::Record,
    leases: &[std::sync::Arc<crate::workers::Connection>],
    cancel: &std::sync::atomic::AtomicBool,
) {
    use std::sync::atomic::Ordering;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    for entry in record
        .entries
        .iter_mut()
        .filter(|entry| unresolved_sftp(entry))
    {
        if cancel.load(Ordering::Relaxed) || tokio::time::Instant::now() >= deadline {
            break;
        }
        let Some(Recovery::Sftp(evidence)) = entry.recovery.as_ref() else {
            continue;
        };
        let observations =
            tokio::time::timeout_at(deadline, inspect_entry(entry, evidence, leases)).await;
        let detail = match observations {
            Ok(observations) => observations,
            Err(_) => String::from("SFTP recovery inspection timed out. Outcome remains unknown."),
        };
        super::annotate(entry, &detail);
    }
}

async fn inspect_entry(
    entry: &EntryResult,
    evidence: &SftpRecovery,
    leases: &[std::sync::Arc<crate::workers::Connection>],
) -> String {
    let label = evidence.path_label();
    let stage = observe_path(evidence.stage.as_ref(), leases).await;
    let source = observe_path(Some(&entry.source), leases).await;
    let destination = observe_path(entry.destination.as_ref(), leases).await;
    format!(
        "SFTP recovery observations. {label} {stage}. Source {source}. Destination {destination}. Outcome remains unknown."
    )
}

async fn observe_path(
    path: Option<&OperationPath>,
    leases: &[std::sync::Arc<crate::workers::Connection>],
) -> String {
    match path {
        Some(OperationPath::Sftp(path)) => observe(path, leases).await,
        Some(OperationPath::Local(path)) => match fs::symlink_metadata(path) {
            Ok(attrs) => format!("present ({:?}, {} bytes)", attrs.file_type(), attrs.len()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => "absent when inspected".into(),
            Err(_) => "could not be inspected".into(),
        },
        None => "not recorded".into(),
    }
}

async fn observe(path: &SftpPath, leases: &[std::sync::Arc<crate::workers::Connection>]) -> String {
    let Some(session) = leases.iter().find(|lease| path.matches_connection(lease)) else {
        return "trusted access unavailable".into();
    };
    match session.lstat_sftp(path.as_bytes()).await {
        Ok(attrs) => format!("present ({:?}, size {:?})", attrs.file_type(), attrs.size),
        Err(error) if error.kind() == io::ErrorKind::NotFound => "absent when inspected".into(),
        Err(_) => "could not be inspected".into(),
    }
}

#[cfg(test)]
mod tests;
