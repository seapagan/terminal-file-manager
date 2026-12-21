use super::*;
use crate::operations::{self, OperationPath, Options, SftpRoute};

mod mutation;

impl Plan {
    pub(crate) fn capture_transfer_source(pane: &Pane, operation: Operation) -> io::Result<Self> {
        if !matches!(operation, Operation::Copy | Operation::Move) {
            return Err(invalid("Expected a copy or move operation"));
        }
        if pane.is_remote() {
            let operands = operations::backend::capture_sftp_operands(pane)?;
            Ok(Self::from_parts(operation, operands, None, None))
        } else {
            Self::capture(pane, operation, Some(pane.local_path().clone()))
        }
    }

    pub(crate) fn affects_sftp_directory(&self, directory: &operations::SftpPath) -> bool {
        self.sftp.as_ref().is_some_and(|sftp| {
            if sftp.route == SftpRoute::Standalone {
                return self.standalone_affects_directory(directory);
            }
            sftp.destination
                .as_ref()
                .is_some_and(|path| path.overlaps(directory))
                || (self.operation == Operation::Move
                    && sftp
                        .source
                        .as_ref()
                        .is_some_and(|path| path.overlaps(directory)))
        })
    }

    /// Freeze a transfer involving one or two authenticated SFTP panes.
    ///
    /// # Errors
    /// Refuses stale listings, mismatched sessions, invalid names and unapproved routes.
    pub fn capture_sftp_transfer(
        app: &crate::app::App,
        pool: &crate::workers::Pool,
        source: usize,
        destination: usize,
        operation: Operation,
        route: operations::SftpRoute,
        options: operations::Options,
    ) -> io::Result<operations::SftpApproval> {
        use crate::app::transfer::{TransferRequest, TransferTarget};

        let from = pane_at(app, source)?;
        let to = pane_at(app, destination)?;
        let request = TransferRequest {
            source,
            source_path: TransferTarget::from_pane(from, source)?.path,
            destination: TransferTarget::from_pane(to, destination)?.path,
            destination_pane: Some(destination),
            route,
            plan: Self::capture_transfer_source(from, operation)?,
            options,
        };
        Self::approve_sftp_request(request, app, pool)
    }

    pub(crate) fn approve_sftp_request(
        mut request: crate::app::transfer::TransferRequest,
        app: &crate::app::App,
        pool: &crate::workers::Pool,
    ) -> io::Result<operations::SftpApproval> {
        use crate::app::transfer::TransferTarget;
        use operations::backend::{SftpPlan, capture_location};

        let from = pane_at(app, request.source)?;
        if TransferTarget::from_pane(from, request.source)?.path != request.source_path {
            return Err(invalid("Source directory changed. Reopen the transfer."));
        }
        let source = capture_location(pool, request.source, from)?;
        let destination = request.capture_destination(app, pool, source.as_ref())?;
        request.plan.sftp = Some(SftpPlan::capture(
            source.as_ref(),
            destination.as_ref(),
            request.route,
            request.options,
        )?);
        request.plan.validate_sftp_route(
            request.route,
            request.options,
            Self::sftp_copy_advertised(pool, request.source),
        )?;
        request
            .plan
            .validate_incoming_name()
            .map_err(|error| invalid(&error.detail))?;
        let leases = if request.route == SftpRoute::Relay {
            vec![
                source.expect("relay source").lease,
                destination.expect("relay destination").lease,
            ]
        } else {
            vec![source.or(destination).expect("SFTP route lease").lease]
        };
        approve_sftp(request.plan, leases, pool)
    }

    pub(crate) fn sftp_copy_advertised(pool: &crate::workers::Pool, source: usize) -> bool {
        matches!(
            pool.ssh_capabilities(source).sftp,
            crate::ssh::capabilities::Check::Complete(protocol) if protocol.copy
        )
    }

    pub(crate) fn sftp_route_unavailable(
        &self,
        route: SftpRoute,
        options: Options,
        copy_data: bool,
    ) -> Option<&'static str> {
        use crate::fs::EntryKind;

        match (route, self.operation) {
            (SftpRoute::SameEndpoint, Operation::Move) if options.checksum => Some(
                "Server-side rename has no independent SHA-256. Disable SHA-256 or select client streaming.",
            ),
            (SftpRoute::SameEndpoint, Operation::Copy)
                if !copy_data
                    && self.operands.iter().any(|entry| {
                        matches!(entry.kind, EntryKind::File | EntryKind::Directory)
                    }) =>
            {
                Some("Server-side copy-data is unconfirmed. Select client streaming to continue.")
            }
            (SftpRoute::SameEndpoint | SftpRoute::SameEndpointStream | SftpRoute::Relay, _)
                if options.checksum
                    && self
                        .operands
                        .iter()
                        .any(|entry| entry.kind == EntryKind::Link) =>
            {
                Some(
                    "SHA-256 is unavailable for symbolic links. Disable SHA-256 or change the selection.",
                )
            }
            _ => None,
        }
    }

    fn validate_sftp_route(
        &self,
        route: SftpRoute,
        options: Options,
        copy_data: bool,
    ) -> io::Result<()> {
        if let Some(message) = self.sftp_route_unavailable(route, options, copy_data) {
            return Err(invalid(message));
        }
        if matches!(
            route,
            SftpRoute::SameEndpoint | SftpRoute::SameEndpointStream | SftpRoute::Relay
        ) {
            self.validate_remote_targets()?;
        }
        Ok(())
    }

    fn validate_remote_targets(&self) -> io::Result<()> {
        let approved = self.sftp.as_ref().expect("approved SFTP route");
        let root = approved
            .destination
            .as_ref()
            .expect("approved SSH destination");
        let source_root = approved.source.as_ref().expect("approved SSH source");
        if !source_root.shares_service(root) {
            return Ok(());
        }
        let sources = self
            .operands
            .iter()
            .map(|entry| self.operation_source(entry))
            .collect::<io::Result<Vec<_>>>()?;
        let names: HashSet<_> = sources.iter().map(|source| source.source_key().1).collect();
        for (entry, source) in self.operands.iter().zip(&sources) {
            let (OperationPath::Sftp(source), Some(OperationPath::Sftp(target))) =
                (source, self.operation_target(entry)?)
            else {
                return Err(invalid("SSH transfer requires exact paths"));
            };
            if names.contains(&Some(target.as_bytes()))
                || (entry.may_recurse() && overlaps_copy_tree(source, root, &target))
            {
                return Err(invalid("Destination overlaps a selected SSH source"));
            }
        }
        Ok(())
    }

    /// Return the frozen SFTP route and verification options.
    pub fn approved_sftp_route(&self) -> Option<(operations::SftpRoute, operations::Options)> {
        self.sftp.as_ref().map(|sftp| (sftp.route, sftp.options))
    }

    /// Return exact source and destination paths for a captured operand.
    ///
    /// # Errors
    /// Refuses a filename that cannot be represented by its destination backend.
    pub fn operation_paths(
        &self,
        entry: &Entry,
    ) -> io::Result<(operations::OperationPath, Option<operations::OperationPath>)> {
        Ok((self.operation_source(entry)?, self.operation_target(entry)?))
    }

    pub(in crate::operations) fn operation_source(
        &self,
        entry: &Entry,
    ) -> io::Result<operations::OperationPath> {
        let source = match &entry.remote {
            Some(remote) => {
                let root = self
                    .sftp
                    .as_ref()
                    .and_then(|plan| plan.source.as_ref())
                    .ok_or_else(|| invalid("Missing SFTP source namespace"))?;
                operations::OperationPath::Sftp(root.listed_child(remote)?)
            }
            None => operations::OperationPath::Local(entry.local_path().clone()),
        };
        Ok(source)
    }

    pub(in crate::operations) fn operation_target(
        &self,
        entry: &Entry,
    ) -> io::Result<Option<operations::OperationPath>> {
        use operations::OperationPath::{Local, Sftp};

        if self
            .sftp
            .as_ref()
            .is_some_and(|plan| plan.route == SftpRoute::Standalone)
        {
            return self.standalone_operation_target(entry);
        }
        if let Some(root) = self
            .sftp
            .as_ref()
            .and_then(|plan| plan.destination.as_ref())
        {
            let name = match self.incoming_name.as_deref() {
                Some(name) => operations::backend::native_protocol_name(name)?,
                None => operations::backend::protocol_name(entry)?,
            };
            return Ok(Some(Sftp(root.child(name)?)));
        }
        if let Some(remote) = &entry.remote {
            return self
                .destination
                .as_ref()
                .map(|parent| {
                    if let Some(name) = self.incoming_name.as_deref() {
                        if let Some(error) = file_name_error(name) {
                            return Err(invalid(error));
                        }
                        Ok(Local(parent.join(name)))
                    } else {
                        operations::backend::download_target(parent, remote).map(Local)
                    }
                })
                .transpose();
        }
        Ok(self.target(entry).map(Local))
    }

    /// Reuse the original endpoint and authentication identity after reconnect.
    ///
    /// # Errors
    /// Refuses an unavailable or differently authenticated endpoint.
    pub(crate) fn approve_sftp_retry(
        self,
        pool: &crate::workers::Pool,
    ) -> io::Result<operations::SftpApproval> {
        let route = self
            .sftp
            .as_ref()
            .ok_or_else(|| invalid("Missing SFTP route"))?;
        let endpoint = match route.route {
            operations::SftpRoute::Upload => route.destination.as_ref(),
            operations::SftpRoute::Download => route.source.as_ref(),
            operations::SftpRoute::Standalone => return self.approve_sftp_mutation(pool),
            _ => None,
        }
        .ok_or_else(|| invalid("Retry requires an approved SFTP route"))?;
        let lease = approved_lease(endpoint, pool)?;
        approve_sftp(self, vec![lease], pool)
    }

    pub(super) fn sftp_retry_eligibility(&self, record: &operations::Record) -> io::Result<()> {
        let mut incomplete = false;
        for entry in &self.operands {
            let source = self.operation_source(entry)?;
            incomplete |= !self.already_transferred(&source)
                && !record
                    .entries
                    .iter()
                    .any(|result| result.source == source && retry_excludes(result));
        }
        if incomplete {
            Ok(())
        } else {
            Err(invalid("No incomplete SFTP operands to retry"))
        }
    }

    pub(in crate::operations) fn already_transferred(
        &self,
        path: &operations::OperationPath,
    ) -> bool {
        match path {
            operations::OperationPath::Local(path) => self.completed.contains(path),
            operations::OperationPath::Sftp(path) => self.completed_sftp.contains(path.as_bytes()),
        }
    }
}

fn overlaps_copy_tree(
    source: &operations::SftpPath,
    destination_root: &operations::SftpPath,
    target: &operations::SftpPath,
) -> bool {
    source.overlaps(target)
        || (source.as_bytes().len() <= destination_root.as_bytes().len()
            && source.overlaps(destination_root))
}

impl crate::app::transfer::TransferRequest {
    fn capture_destination(
        &mut self,
        app: &crate::app::App,
        pool: &crate::workers::Pool,
        source: Option<&operations::backend::SftpLocation>,
    ) -> io::Result<Option<operations::backend::SftpLocation>> {
        use operations::backend::SftpLocation;

        self.plan.destination = self.destination.as_local().map(PathBuf::from);
        if let Some(index) = self.destination_pane {
            return self.capture_destination_pane(app, pool, index);
        }
        let OperationPath::Sftp(path) = &self.destination else {
            return Ok(None);
        };
        let lease = match source {
            Some(source) if path.matches_connection(&source.lease) => source.lease.clone(),
            Some(_) if self.route != SftpRoute::Relay => {
                return Err(invalid(
                    "Destination SSH endpoint changed. Reopen the transfer.",
                ));
            }
            Some(_) => approved_lease(path, pool)?,
            None => approved_lease(path, pool)?,
        };
        Ok(Some(SftpLocation {
            path: path.clone(),
            lease,
        }))
    }

    fn capture_destination_pane(
        &mut self,
        app: &crate::app::App,
        pool: &crate::workers::Pool,
        index: usize,
    ) -> io::Result<Option<operations::backend::SftpLocation>> {
        use crate::app::transfer::TransferTarget;

        let pane = pane_at(app, index)?;
        if TransferTarget::from_pane(pane, index)?.path != self.destination {
            return Err(invalid("Destination changed. Reopen the transfer."));
        }
        if !pane.is_remote() {
            self.plan.capture_destination(pane)?;
        }
        operations::backend::capture_location(pool, index, pane)
    }
}

fn approved_lease(
    path: &operations::SftpPath,
    pool: &crate::workers::Pool,
) -> io::Result<std::sync::Arc<crate::workers::Connection>> {
    pool.operation_leases()
        .into_iter()
        .find(|lease| path.matches_connection(lease))
        .ok_or_else(|| invalid("Connect to the approved authenticated SSH endpoint"))
}

fn approve_sftp(
    plan: Plan,
    leases: Vec<std::sync::Arc<crate::workers::Connection>>,
    pool: &crate::workers::Pool,
) -> io::Result<operations::SftpApproval> {
    let runtime = pool
        .operation_runtime()
        .ok_or_else(|| invalid("SSH worker runtime unavailable"))?;
    Ok(operations::SftpApproval {
        plan,
        leases,
        runtime,
    })
}

fn pane_at(app: &crate::app::App, index: usize) -> io::Result<&Pane> {
    app.panes
        .get(index)
        .ok_or_else(|| invalid("Unknown operation pane"))
}

#[cfg(test)]
mod tests {
    mod retry;
    mod same_endpoint;
    use super::*;
    use crate::fs::EntryKind;
    use operations::{EntryResult, OperationPath, Outcome, Record, SftpPath, SftpRoute};
    use russh_sftp::protocol::FileAttributes;

    fn remote(raw: &[u8]) -> SftpPath {
        SftpPath::new(
            crate::ssh::endpoint::Endpoint::parse("fixture@host").unwrap(),
            crate::ssh::FilesystemIdentity {
                host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
                authentication: crate::ssh::Authentication::Password,
            },
            raw,
        )
        .unwrap()
    }

    fn result(raw: &[u8], kind: EntryKind, outcome: Outcome) -> EntryResult {
        EntryResult {
            source: OperationPath::Sftp(remote(raw)),
            destination: None,
            recovery: None,
            trash: None,
            kind,
            outcome,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            detail: String::new(),
        }
    }

    fn download_plan(path: &[u8], name: &[u8], permissions: u32) -> Plan {
        let mut plan = Plan::mkdir("local".into());
        plan.operation = Operation::Move;
        plan.sftp = Some(operations::backend::SftpPlan {
            source: Some(remote(b"/source")),
            destination: None,
            route: SftpRoute::Download,
            options: Default::default(),
        });
        plan.operands = vec![Entry::from_sftp_metadata(
            path.into(),
            name.into(),
            FileAttributes {
                permissions: Some(permissions),
                ..Default::default()
            },
            0,
        )];
        plan
    }

    #[test]
    fn download_rejects_an_operand_outside_the_approved_remote_directory() {
        let mut plan = download_plan(b"/other/file", b"file", 0o100644);
        plan.incoming_name = Some("safe-name".into());
        let error = plan.operation_paths(&plan.operands[0]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("outside the approved directory"));
    }

    #[test]
    fn explicit_download_name_keeps_the_original_protocol_source() {
        let name = b"file%\xff";
        let path = b"/source/file%\xff";
        let mut plan = download_plan(path, name, 0o100644);
        plan.incoming_name = Some("renamed".into());
        let (source, target) = plan.operation_paths(&plan.operands[0]).unwrap();
        assert_eq!(source, OperationPath::Sftp(remote(path)));
        assert_eq!(
            target,
            Some(OperationPath::Local(
                std::path::Path::new("local").join("renamed")
            ))
        );
    }

    #[test]
    fn partial_download_retry_keeps_root_but_excludes_committed_children() {
        let plan = download_plan(b"/source/tree", b"tree", 0o40755);
        let record = Record {
            entries: vec![
                result(b"/source/tree", EntryKind::Directory, Outcome::Changed),
                result(b"/source/tree/done", EntryKind::File, Outcome::Completed),
                result(
                    b"/source/tree/retained",
                    EntryKind::File,
                    Outcome::CopiedSourceRetained,
                ),
                result(b"/source/tree/skipped", EntryKind::File, Outcome::Skipped),
            ],
        };
        let retry = plan.retry(&record).unwrap();
        assert_eq!(retry.operands.len(), 1);
        for (path, expected) in [
            (b"/source/tree".as_slice(), false),
            (b"/source/tree/done", true),
            (b"/source/tree/retained", true),
            (b"/source/tree/skipped", false),
        ] {
            assert_eq!(
                retry.already_transferred(&OperationPath::Sftp(remote(path))),
                expected
            );
        }
    }
}
