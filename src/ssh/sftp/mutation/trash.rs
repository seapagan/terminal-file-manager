//! Move one approved entry into a qualified Freedesktop Trash directory.
use super::{
    rename::{Rename, validate_paths},
    *,
};
use crate::ssh::sftp::primitives::exact_file_bytes;

pub(crate) struct SftpTrashRequest<'a> {
    pub(crate) source: &'a [u8],
    pub(crate) expected: &'a FileAttributes,
    pub(crate) expected_link_target: Option<&'a [u8]>,
    pub(crate) payload: &'a [u8],
    pub(crate) metadata: &'a [u8],
    pub(crate) metadata_bytes: &'a [u8],
    pub(crate) owner_uid: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SftpTrashPhase {
    #[default]
    Metadata,
    Rename,
    Verify,
    Cleanup,
}

#[derive(Debug)]
pub(crate) struct SftpTrashFailure {
    pub(crate) receipt: SftpReceipt,
    pub(crate) error: SftpMutation,
    pub(crate) phase: SftpTrashPhase,
    pub(crate) writer: SftpWriterState,
    pub(crate) acknowledged_bytes: u64,
    pub(crate) metadata_may_remain: bool,
}

#[derive(Default)]
struct TransactionProgress {
    phase: SftpTrashPhase,
    metadata_removed: bool,
}

impl TransactionProgress {
    fn failure(self, error: SftpMutation, mut writer: WriterProgress) -> SftpTrashFailure {
        let error = match (self.phase, error) {
            (SftpTrashPhase::Verify, SftpMutation::Failed(error)) => {
                writer.receipt.issues.push((
                    SftpRequest::InspectTrash,
                    SftpRequestIssue::ObservationFailed,
                ));
                SftpMutation::OutcomeUnknown {
                    operation: SftpRequest::InspectTrash,
                    error,
                }
            }
            (_, error) => error,
        };
        SftpTrashFailure {
            receipt: writer.receipt,
            phase: self.phase,
            writer: writer.state,
            acknowledged_bytes: writer.bytes,
            metadata_may_remain: !self.metadata_removed
                && !writer.stage_removed
                && writer.state != SftpWriterState::Absent,
            error,
        }
    }
}

impl Session {
    /// Execute a Trash pair on one SFTP channel after adapter placement revalidation.
    ///
    /// The caller holds claims on the exact source, payload and metadata paths.
    /// Failure evidence must be retained when a request is unconfirmed or metadata remains.
    pub(crate) async fn trash_sftp_operation(
        &self,
        request: SftpTrashRequest<'_>,
        verify_placement: impl AsyncFnOnce(&RawSftpSession) -> io::Result<()>,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> Result<(), SftpTrashFailure> {
        let mut progress = TransactionProgress::default();
        let transaction = Trash::new(request).map_err(|error| {
            TransactionProgress::default().failure(error, WriterProgress::default())
        })?;
        let (result, writer) = self
            .sftp_mutation((cancelled, None), async |sftp, version, limits, pending| {
                let sync = advertised(version, extensions::FSYNC);
                transaction
                    .execute(sftp, limits, sync, verify_placement, pending, &mut progress)
                    .await
            })
            .await;
        result.map_err(|error| progress.failure(error, writer))
    }
}

struct Trash<'a> {
    request: SftpTrashRequest<'a>,
    rename: Rename<'a>,
    metadata: SftpString,
}

impl<'a> Trash<'a> {
    fn new(request: SftpTrashRequest<'a>) -> Result<Self, SftpMutation> {
        validate_pair(&request)?;
        let rename = Rename::new(
            request.source,
            request.expected,
            request.expected_link_target,
            request.payload,
            None,
        )?;
        Ok(Self {
            metadata: request.metadata.into(),
            rename,
            request,
        })
    }

    async fn execute(
        &self,
        sftp: &RawSftpSession,
        limits: Limits,
        sync: bool,
        verify_placement: impl AsyncFnOnce(&RawSftpSession) -> io::Result<()>,
        pending: &mut Pending<'_>,
        progress: &mut TransactionProgress,
    ) -> Result<(), SftpMutation> {
        verify_on_channel(sftp, verify_placement, pending).await?;
        let parents = self.prepare_reservation(sftp).await?;
        let owned = self
            .reserve(sftp, &parents.metadata, limits, sync, pending)
            .await?;

        self.verify_metadata(sftp, &owned, limits).await?;
        parents.validate(sftp).await?;
        self.require_owned(sftp, &owned).await?;
        progress.phase = SftpTrashPhase::Rename;
        self.rename_payload(sftp, &parents, &owned, limits, pending, progress)
            .await?;

        progress.phase = SftpTrashPhase::Verify;
        self.verify_pair(sftp, &parents, &owned, limits).await
    }

    async fn prepare_reservation(
        &self,
        sftp: &RawSftpSession,
    ) -> Result<TrashParents, SftpMutation> {
        let parents = TrashParents::capture(sftp, &self.request).await?;
        parents.validate(sftp).await?;
        self.rename.validate_source(sftp).await?;
        guards::require_absent(sftp, &self.metadata).await?;
        guards::require_absent(sftp, &self.request.payload.into()).await?;
        Ok(parents)
    }

    async fn rename_payload(
        &self,
        sftp: &RawSftpSession,
        parents: &TrashParents,
        owned: &FileAttributes,
        limits: Limits,
        pending: &mut Pending<'_>,
        progress: &mut TransactionProgress,
    ) -> Result<(), SftpMutation> {
        self.rename
            .validate(sftp, (&parents.source, Some(&parents.payload)))
            .await?;
        pending.check_stopping()?;
        match self.rename.standard_rename(sftp, pending).await {
            Ok(()) => Ok(()),
            Err(error @ SftpMutation::OutcomeUnknown { .. }) => Err(error),
            Err(error) => {
                progress.phase = SftpTrashPhase::Cleanup;
                self.cleanup(sftp, parents, owned, limits, pending).await?;
                progress.metadata_removed = true;
                progress.phase = SftpTrashPhase::Rename;
                Err(error)
            }
        }
    }

    async fn reserve(
        &self,
        sftp: &RawSftpSession,
        parents: &guards::Parents,
        limits: Limits,
        sync: bool,
        pending: &mut Pending<'_>,
    ) -> Result<FileAttributes, SftpMutation> {
        let mut bytes = self.request.metadata_bytes;
        let write = StageWrite {
            size: bytes.len() as u64,
            limits,
            options: SftpStageOptions::default(),
            sync,
            verify_handle: true,
            reopen_for_metadata: false,
        };
        let seal = stage(
            sftp,
            &self.metadata,
            &mut bytes,
            write,
            Some(parents),
            pending,
        )
        .await?;
        parents.validate(sftp).await?;
        let (attrs, _) = verify_stage(sftp, &self.metadata, write, seal).await?;
        if attrs.uid != Some(self.request.owner_uid)
            || attrs.permissions.map(|mode| mode & 0o7777) != Some(0o600)
        {
            return Err(invalid(
                "SFTP Trash metadata is not a private owned regular file",
            ));
        }
        Ok(attrs)
    }

    async fn verify_metadata(
        &self,
        sftp: &RawSftpSession,
        owned: &FileAttributes,
        limits: Limits,
    ) -> Result<(), SftpMutation> {
        self.require_owned(sftp, owned).await?;
        exact_file_bytes(sftp, &self.metadata, self.request.metadata_bytes, limits)
            .await
            .map_err(SftpMutation::Failed)?;
        self.require_owned(sftp, owned).await
    }

    async fn require_owned(
        &self,
        sftp: &RawSftpSession,
        owned: &FileAttributes,
    ) -> Result<(), SftpMutation> {
        let attrs = stage_attributes(sftp, &self.metadata).await?;
        if !same_stage(owned, &attrs) {
            return Err(invalid(
                "SFTP Trash metadata differs from the exclusive reservation",
            ));
        }
        Ok(())
    }

    async fn cleanup(
        &self,
        sftp: &RawSftpSession,
        parents: &TrashParents,
        owned: &FileAttributes,
        limits: Limits,
        pending: &mut Pending<'_>,
    ) -> Result<(), SftpMutation> {
        parents.validate(sftp).await?;
        self.verify_metadata(sftp, owned, limits).await?;
        self.rename
            .validate(sftp, (&parents.source, Some(&parents.payload)))
            .await?;
        parents.metadata.validate(sftp).await?;
        self.require_owned(sftp, owned).await?;
        pending
            .request(
                SftpRequest::TrashMetadataRemove,
                sftp.remove(self.metadata.clone()),
            )
            .await?;
        Ok(())
    }

    async fn verify_pair(
        &self,
        sftp: &RawSftpSession,
        parents: &TrashParents,
        owned: &FileAttributes,
        limits: Limits,
    ) -> Result<(), SftpMutation> {
        parents.validate(sftp).await?;
        let payload = self.request.payload.into();
        let attrs = stage_attributes(sftp, &payload).await?;
        if !same_stage(self.request.expected, &attrs) {
            return Err(invalid(
                "SFTP Trash payload differs from the approved entry",
            ));
        }
        if let Some(target) = self.request.expected_link_target {
            link::verify_target(sftp, &payload, &attrs, &target.into()).await?;
        }
        guards::require_absent(sftp, &self.request.source.into()).await?;
        self.verify_metadata(sftp, owned, limits).await
    }
}

struct TrashParents {
    source: guards::Parents,
    payload: guards::Parents,
    metadata: guards::Parents,
}

impl TrashParents {
    async fn capture(
        sftp: &RawSftpSession,
        request: &SftpTrashRequest<'_>,
    ) -> Result<Self, SftpMutation> {
        let payload = guards::Parents::capture(sftp, request.payload).await?;
        let metadata = guards::Parents::capture(sftp, request.metadata).await?;
        payload.require_private_trash(request.owner_uid)?;
        metadata.require_private_trash(request.owner_uid)?;
        let source = guards::Parents::capture(sftp, request.source).await?;
        Ok(Self {
            source,
            payload,
            metadata,
        })
    }

    async fn validate(&self, sftp: &RawSftpSession) -> Result<(), SftpMutation> {
        self.source.validate(sftp).await?;
        self.payload.validate(sftp).await?;
        self.metadata.validate(sftp).await
    }
}

async fn verify_on_channel(
    sftp: &RawSftpSession,
    verify_placement: impl AsyncFnOnce(&RawSftpSession) -> io::Result<()>,
    pending: &Pending<'_>,
) -> Result<(), SftpMutation> {
    pending.check_stopping()?;
    timeout(CONNECT_TIMEOUT, verify_placement(sftp))
        .await
        .map_err(|_| SftpMutation::Failed(timed_out("SFTP Trash placement verification")))?
        .map_err(SftpMutation::Failed)?;
    pending.check_stopping()
}

fn validate_pair(request: &SftpTrashRequest<'_>) -> Result<(), SftpMutation> {
    let files = parent(request.payload)?;
    let info = parent(request.metadata)?;
    let (Some(files_root), Some(info_root)) =
        (files.strip_suffix(b"files/"), info.strip_suffix(b"info/"))
    else {
        return Err(invalid(
            "SFTP Trash requires exact files and info directories",
        ));
    };
    if files_root != info_root || !files_root.ends_with(b"/") {
        return Err(invalid("SFTP Trash pair must share one root"));
    }
    if request.metadata[info.len()..].strip_suffix(b".trashinfo")
        != Some(&request.payload[files.len()..])
        || request.metadata_bytes.is_empty()
    {
        return Err(invalid(
            "SFTP Trash metadata must match the exact payload name",
        ));
    }
    validate_paths(request.source, request.metadata)?;
    Ok(())
}

#[cfg(test)]
#[path = "trash/tests.rs"]
mod tests;
