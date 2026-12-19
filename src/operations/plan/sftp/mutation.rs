use super::{OperationPath, Plan, SftpRoute, approve_sftp, approved_lease, invalid};
use crate::{
    app::Pane,
    operations::{Operation, SftpApproval, SftpPath, backend},
};
use std::io;

impl Plan {
    /// Freeze a standalone SFTP operation and its visible operands.
    ///
    /// # Errors
    /// Requires a current authenticated listing and a supported mutation.
    pub fn capture_sftp_mutation(pane: &Pane, operation: Operation) -> io::Result<Self> {
        let (endpoint, identity, raw) = pane.sftp_operation_location()?;
        let root = SftpPath::new(endpoint.clone(), identity.clone(), raw)?;
        let mut plan = if operation.creates_entry() {
            Self::mkdir(Default::default())
        } else {
            backend::capture_sftp_operands(pane, operation, None)?
        };
        plan.operation = operation;
        plan.destination = None;
        plan.sftp = Some(backend::SftpPlan {
            destination: names_destination(operation).then(|| root.clone()),
            source: Some(root),
            route: SftpRoute::Standalone,
            options: Default::default(),
        });
        plan.validate_sftp_mutation_sources()?;
        Ok(plan)
    }

    pub(crate) fn sftp_mutation_root(&self) -> Option<&SftpPath> {
        self.standalone_plan()?.source.as_ref()
    }

    fn standalone_plan(&self) -> Option<&backend::SftpPlan> {
        self.sftp
            .as_ref()
            .filter(|sftp| sftp.route == SftpRoute::Standalone)
    }

    /// Resolve the frozen namespace to a currently authenticated connection.
    ///
    /// # Errors
    /// Refuses invalid intent and unavailable or differently authenticated connections.
    pub fn approve_sftp_mutation(self, pool: &crate::workers::Pool) -> io::Result<SftpApproval> {
        self.validate_sftp_mutation()?;
        let root = self
            .sftp_mutation_root()
            .ok_or_else(|| invalid("Missing approved SFTP mutation root"))?;
        let lease = approved_lease(root, pool)?;
        approve_sftp(self, vec![lease], pool)
    }

    /// Derive the exact named target for a standalone create or rename.
    ///
    /// # Errors
    /// Requires a single valid SFTP component and a frozen destination root.
    pub(in crate::operations) fn sftp_mutation_target(&self) -> io::Result<Option<SftpPath>> {
        let sftp = self
            .standalone_plan()
            .ok_or_else(|| invalid("Missing standalone SFTP route"))?;
        match (
            names_destination(self.operation),
            sftp.destination.as_ref(),
            self.incoming_name.as_deref(),
        ) {
            (true, Some(root), Some(name)) => {
                root.child(backend::native_protocol_name(name)?).map(Some)
            }
            (true, None, _) => Err(invalid("Missing approved SFTP mutation destination")),
            (true, Some(_), None) => Err(invalid("Enter one SFTP filename")),
            (false, None, None) => Ok(None),
            (false, _, _) => Err(invalid("SFTP mutation does not accept a destination name")),
        }
    }

    pub(in crate::operations) fn validate_sftp_mutation(&self) -> io::Result<()> {
        self.validate_sftp_mutation_sources()?;
        if self.sftp_mutation_root().is_none() {
            return Err(invalid("Missing approved SFTP mutation root"));
        }
        if let Some(target) = self.sftp_mutation_target()?
            && self.operation == Operation::Rename
            && self.operation_source(&self.operands[0])? == OperationPath::Sftp(target)
        {
            return Err(invalid("SFTP rename requires a different name"));
        }
        Ok(())
    }

    fn validate_sftp_mutation_sources(&self) -> io::Result<()> {
        let count = self.operands.len();
        match self.operation {
            Operation::CreateFile | Operation::Mkdir if count == 0 => return Ok(()),
            Operation::Rename if count == 1 => {}
            Operation::Permissions(_) | Operation::Delete | Operation::Trash if count != 0 => {}
            _ => {
                return Err(invalid(
                    "Invalid operand scope for standalone SFTP operation",
                ));
            }
        }
        for entry in &self.operands {
            if !matches!(self.operation_source(entry)?, OperationPath::Sftp(_)) {
                return Err(invalid(
                    "Standalone SFTP operation requires listed SFTP operands",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn standalone_operation_target(
        &self,
        entry: &crate::fs::Entry,
    ) -> io::Result<Option<OperationPath>> {
        if self.operation != Operation::Trash {
            return self
                .sftp_mutation_target()
                .map(|target| target.map(OperationPath::Sftp));
        }
        let OperationPath::Sftp(root) = self.operation_source(entry)? else {
            return Err(invalid("SSH Trash requires a remote source"));
        };
        Ok(self
            .preview
            .as_ref()
            .and_then(|preview| preview.sftp_trash(&root))
            .map(|trash| OperationPath::Sftp(trash.payload.clone())))
    }

    pub(in crate::operations) fn validate_sftp_trash_preview(&self) -> io::Result<()> {
        let preview = self
            .preview
            .as_ref()
            .ok_or_else(|| invalid("Review and confirm an SSH Trash preview first"))?;
        for entry in &self.operands {
            let OperationPath::Sftp(root) = self.operation_source(entry)? else {
                return Err(invalid("SSH Trash requires a remote source"));
            };
            preview
                .sftp_trash(&root)
                .ok_or_else(|| invalid("Missing approved SFTP Trash paths"))?;
        }
        Ok(())
    }

    pub(super) fn standalone_affects_directory(&self, directory: &SftpPath) -> bool {
        self.sftp_mutation_target()
            .ok()
            .flatten()
            .is_some_and(|path| path.overlaps(directory))
            || self.operands.iter().any(|entry| {
                let Ok(OperationPath::Sftp(path)) = self.operation_source(entry) else {
                    return false;
                };
                path.overlaps(directory)
                    || self
                        .preview
                        .as_ref()
                        .and_then(|preview| preview.sftp_trash(&path))
                        .is_some_and(|trash| {
                            trash.payload.overlaps(directory) || trash.info.overlaps(directory)
                        })
            })
    }
}

fn names_destination(operation: Operation) -> bool {
    operation.creates_entry() || operation == Operation::Rename
}

#[cfg(test)]
mod tests;
