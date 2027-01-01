//! Secret-free SFTP exit reports and read-only reconciliation evidence.
use crate::operations::{EntryResult, Job, OperationPath, Outcome, Recovery, SftpPath};
use crate::ssh::{SftpReceipt, SftpRequest, SftpWriterState};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

mod inspection;
pub use inspection::RecoveryInspection;
pub(in crate::operations) use inspection::inspect_sftp;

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
    pub(in crate::operations) fn verified_before_publication(&self) -> bool {
        use crate::ssh::SftpRequestIssue;

        // A verified symlink has an acknowledged creation and no file writer.
        self.phase == SftpRecoveryPhase::Publication
            && self.last_acknowledged == Some(SftpRecoveryPhase::StageVerified)
            && matches!(
                self.writer,
                SftpWriterState::Closed | SftpWriterState::LinkCreated
            )
            && self.receipt.last_acknowledged.is_none()
            && matches!(
                self.receipt.issues.as_slice(),
                [(
                    SftpRequest::Publish | SftpRequest::Replace,
                    SftpRequestIssue::NotSubmitted
                )]
            )
    }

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
            .or_else(|| (!failure.receipt.writes().is_empty()).then_some(SftpRequest::Write))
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

pub(crate) struct ReportJob {
    id: u64,
    operation: crate::operations::Operation,
    record: std::sync::Arc<crate::operations::Record>,
}

pub(crate) fn exit_report_jobs(history: &[Job]) -> Vec<ReportJob> {
    history
        .iter()
        .filter_map(|job| {
            Some(ReportJob {
                id: job.id,
                operation: job.plan.operation,
                record: job.record.as_ref()?.clone(),
            })
        })
        .collect()
}

pub(crate) fn write_exit_report(config: &Path, history: &[ReportJob]) -> io::Result<PathBuf> {
    let root = config
        .parent()
        .ok_or_else(|| io::Error::other("Recovery report directory unavailable"))?;
    let directory = root.join("recovery");
    prepare_directory(root, &directory)?;
    let mut private = tempfile::Builder::new()
        .prefix(".sftp-exit-")
        .suffix(".txt")
        .tempfile_in(&directory)?;
    {
        use io::Write as _;
        let mut output = io::BufWriter::new(private.as_file_mut());
        write_report(&mut output, history)?;
        output.flush()?;
    }
    private.as_file().sync_all()?;
    publish(private)
}

fn publish(private: tempfile::NamedTempFile) -> io::Result<PathBuf> {
    let name = private
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix('.'))
        .ok_or_else(|| io::Error::other("Invalid temporary report name"))?;
    let published = private.path().with_file_name(name);
    private
        .persist_noclobber(&published)
        .map_err(|error| error.error)?;
    Ok(published)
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

fn write_report(output: &mut impl io::Write, history: &[ReportJob]) -> io::Result<()> {
    writeln!(
        output,
        "TFM SFTP recovery report v1\nSent requests may still complete. Inspect the listed paths before taking action."
    )?;
    for job in history {
        let mut entries = job
            .record
            .entries
            .iter()
            .filter(|entry| {
                entry.recovery.as_ref().is_some_and(|recovery| {
                    matches!(recovery, Recovery::AbandonedDownload { .. })
                        || recovery.sftp_evidence().next().is_some()
                })
            })
            .peekable();
        if entries.peek().is_none() {
            continue;
        }
        writeln!(output, "\nJob {} ({:?})", job.id, job.operation)?;
        for entry in entries {
            writeln!(output, "  Outcome: {:?}", entry.outcome)?;
            visit_evidence(entry, |label, value| writeln!(output, "  {label}: {value}"))?;
        }
    }
    Ok(())
}

pub(crate) fn visit_evidence<E>(
    entry: &EntryResult,
    mut visit: impl FnMut(&'static str, String) -> Result<(), E>,
) -> Result<(), E> {
    visit_paths(entry, &mut visit)?;
    if let Some(recovery) = &entry.recovery {
        visit_staging(recovery, &mut visit)?;
        for evidence in recovery.sftp_evidence() {
            evidence.visit(&mut visit)?;
        }
    }
    if let Some(inspection) = &entry.inspection {
        inspection.visit(&mut visit)?;
    }
    Ok(())
}

fn visit_staging<E>(
    recovery: &Recovery,
    visit: &mut impl FnMut(&'static str, String) -> Result<(), E>,
) -> Result<(), E> {
    if let Recovery::AbandonedDownload { root, sibling } = recovery {
        visit("Abandoned download stage", evidence_native_path(root))?;
        if let Some(path) = sibling {
            visit("Empty staging file", evidence_native_path(path))?;
        }
        visit("Destination publication", "Not attempted".into())?;
    } else if let Some(path) = recovery.staging_path() {
        visit("Owned staging checkpoint", evidence_native_path(path))?;
    }
    Ok(())
}

fn visit_paths<E>(
    entry: &EntryResult,
    visit: &mut impl FnMut(&'static str, String) -> Result<(), E>,
) -> Result<(), E> {
    visit("Source", evidence_path(&entry.source))?;
    if let Some(destination) = &entry.destination {
        visit("Destination", evidence_path(destination))?;
    }
    if entry.destination_committed
        && (entry.source.as_local().is_none()
            || entry
                .destination
                .as_ref()
                .is_some_and(|path| path.as_local().is_none()))
    {
        visit("Destination publication", "Acknowledged".into())?;
    }
    Ok(())
}

fn evidence_path(path: &OperationPath) -> String {
    match path {
        OperationPath::Local(path) => evidence_native_path(path),
        OperationPath::Sftp(path) => format!("{path} ({})", path.identity_summary()),
    }
}

fn evidence_native_path(path: &Path) -> String {
    path.to_str()
        .filter(|path| !path.chars().any(char::is_control))
        .map_or_else(
            || format!("{:?} (escaped native path)", path.as_os_str()),
            str::to_owned,
        )
}

impl SftpRecovery {
    fn visit<E>(
        &self,
        visit: &mut impl FnMut(&'static str, String) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Some(stage) = &self.stage {
            visit(self.path_label(), evidence_path(stage))?;
        }
        let acknowledged = self
            .receipt
            .last_acknowledged
            .map(|request| request.to_string())
            .or_else(|| self.last_acknowledged.map(|phase| format!("{phase:?}")))
            .unwrap_or_else(|| "None observed".into());
        for (label, value) in [
            ("Phase", format!("{:?}", self.phase)),
            ("Last acknowledged", acknowledged),
            ("Writer", writer_state(self.writer).into()),
            ("Acknowledged bytes", self.acknowledged_bytes.to_string()),
        ] {
            visit(label, value)?;
        }
        let requests = self
            .receipt
            .issues
            .iter()
            .map(|&(request, issue)| (request_issue_label(issue), request.to_string()));
        let writes = self.receipt.writes().iter().map(|range| {
            (
                range
                    .issue
                    .map_or("Acknowledged write", request_issue_label),
                format!(
                    "SFTP write at byte {} ({} bytes)",
                    range.offset, range.length
                ),
            )
        });
        for (label, detail) in writes.chain(requests) {
            visit(label, detail)?;
        }
        Ok(())
    }
}

fn request_issue_label(issue: crate::ssh::SftpRequestIssue) -> &'static str {
    use crate::ssh::SftpRequestIssue::*;
    match issue {
        Unresolved => "Unresolved request",
        Rejected => "Rejected request",
        NotSubmitted => "Request not submitted",
        ObservationFailed => "Observation failed",
    }
}

fn writer_state(writer: SftpWriterState) -> &'static str {
    use SftpWriterState::*;
    match writer {
        Absent => "No writer",
        CreateUnconfirmed => "Creation unconfirmed",
        Open => "Opened",
        CloseUnconfirmed => "Close unconfirmed",
        Closed => "Close acknowledged",
        LinkCreated => "Symlink acknowledged",
    }
}

pub(in crate::operations) fn sftp_recovery_pending(entry: &EntryResult) -> bool {
    entry.recovery.as_ref().is_some_and(|recovery| {
        recovery.sftp_stage().is_some()
            || entry.outcome == Outcome::OutcomeUnknown && recovery.allows_sftp_exit()
    })
}

#[cfg(test)]
mod tests;
