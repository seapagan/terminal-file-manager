//! Secret-free SFTP exit reports and read-only reconciliation evidence.
use crate::operations::{EntryResult, Job, OperationPath, Outcome, Recovery, SftpPath};
use crate::ssh::{SftpReceipt, SftpRequest, SftpWriterState};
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
    StageMetadata,
    StageSync,
    StageInspection,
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
    pub receipt: SftpReceipt,
    pub stage: Option<OperationPath>,
    pub phase: SftpRecoveryPhase,
    pub last_acknowledged: Option<SftpRecoveryPhase>,
    pub writer: SftpWriterState,
    pub acknowledged_bytes: u64,
}

impl SftpRecovery {
    pub(crate) fn needs_operand_claims(&self) -> bool {
        self.stage.is_none()
            || !matches!(
                self.phase,
                SftpRecoveryPhase::StageCreation
                    | SftpRecoveryPhase::StageWrite
                    | SftpRecoveryPhase::StageClose
                    | SftpRecoveryPhase::StageMetadata
                    | SftpRecoveryPhase::StageSync
                    | SftpRecoveryPhase::StageInspection
                    | SftpRecoveryPhase::StageCleanup
                    | SftpRecoveryPhase::TrashMetadata
                    | SftpRecoveryPhase::TrashCleanup
            )
    }

    pub(crate) fn path_label(&self) -> &'static str {
        match self.phase {
            SftpRecoveryPhase::TrashStore => "Trash directory",
            SftpRecoveryPhase::TrashMetadata
            | SftpRecoveryPhase::TrashRename
            | SftpRecoveryPhase::TrashCleanup => "Recovery metadata",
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
        if failure.stage_removed || failure.writer == SftpWriterState::Absent {
            return Ok(None);
        }
        let path = destination.raw_sibling(failure.path.as_bytes())?;
        let phase = failure
            .receipt
            .unresolved()
            .or_else(|| failure.receipt.issues.first().map(|&(purpose, _)| purpose))
            .or(failure.receipt.last_acknowledged)
            .map_or(SftpRecoveryPhase::StageCreation, stage_phase);
        Ok(Some(Self::writer_failure(
            path,
            phase,
            failure.writer,
            failure.acknowledged_bytes,
            failure.receipt.clone(),
        )))
    }

    pub(in crate::operations) fn writer_failure(
        path: SftpPath,
        phase: SftpRecoveryPhase,
        writer: SftpWriterState,
        acknowledged_bytes: u64,
        receipt: SftpReceipt,
    ) -> Self {
        Self {
            stage: Some(OperationPath::Sftp(path)),
            phase,
            last_acknowledged: receipt.last_acknowledged.map(stage_phase),
            writer,
            acknowledged_bytes,
            receipt,
        }
    }
}

fn stage_phase(request: SftpRequest) -> SftpRecoveryPhase {
    use SftpRecoveryPhase as P;
    match request {
        SftpRequest::Open | SftpRequest::Symlink => P::StageCreation,
        SftpRequest::Write | SftpRequest::CopyData => P::StageWrite,
        SftpRequest::StageMetadata => P::StageMetadata,
        SftpRequest::Fsync => P::StageSync,
        SftpRequest::StageFstat | SftpRequest::StageInspection | SftpRequest::Checksum => {
            P::StageInspection
        }
        SftpRequest::Close => P::StageClose,
        SftpRequest::StageRemove => P::StageCleanup,
        SftpRequest::TrashMetadataRemove => P::TrashCleanup,
        SftpRequest::Rename | SftpRequest::InspectTrash => P::TrashRename,
        _ => P::StageInspection,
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
        if record
            .entries
            .iter()
            .filter_map(|entry| entry.recovery.as_ref())
            .flat_map(Recovery::sftp_evidence)
            .next()
            .is_none()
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
    for evidence in entry.recovery.iter().flat_map(Recovery::sftp_evidence) {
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
        if !evidence.receipt.issues.is_empty() {
            writeln!(text, "  Requests: {:?}", evidence.receipt.issues)
                .expect("format request receipts");
        }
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

pub(in crate::operations) fn sftp_recovery_pending(entry: &EntryResult) -> bool {
    entry.recovery.as_ref().is_some_and(|recovery| {
        recovery.sftp_stage().is_some()
            || entry.outcome == Outcome::OutcomeUnknown && recovery.sftp().is_some()
    })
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
        .filter(|entry| sftp_recovery_pending(entry))
    {
        if cancel.load(Ordering::Relaxed) || tokio::time::Instant::now() >= deadline {
            break;
        }
        let Some(evidence) = entry
            .recovery
            .as_ref()
            .and_then(|recovery| recovery.sftp_stage().or_else(|| recovery.sftp()))
        else {
            continue;
        };
        let observations =
            tokio::time::timeout_at(deadline, inspect_entry(entry, evidence, leases)).await;
        let detail = match observations {
            Ok(observations) => observations,
            Err(_) if entry.outcome == Outcome::OutcomeUnknown => {
                String::from("SFTP recovery inspection timed out. Outcome remains unknown.")
            }
            Err(_) => String::from("SFTP recovery inspection timed out."),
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
    let note = if entry.outcome == Outcome::OutcomeUnknown {
        " Outcome remains unknown."
    } else {
        ""
    };
    format!(
        "SFTP recovery observations. {label} {stage}. Source {source}. Destination {destination}.{note}"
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
