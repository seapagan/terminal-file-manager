//! Standalone namespace and metadata mutations on the approved SFTP lease.
use super::*;

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn create_entry(&mut self) {
        let route = self.plan.sftp.as_ref().expect("approved creation plan");
        let root = route
            .destination
            .as_ref()
            .expect("approved creation directory");
        let kind = if self.plan.operation == Operation::Mkdir {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        let mut result = entry_result(OperationPath::Sftp(root.clone()), kind);
        let outcome = self.create_at(&mut result).await;
        finish_result(&mut result, outcome);
        self.push_result(result);
    }

    async fn create_at(&mut self, result: &mut EntryResult) -> Result<()> {
        self.check_cancel()?;
        let target = self
            .plan
            .sftp_mutation_target()?
            .ok_or_else(|| invalid("Missing SFTP creation target"))?;
        let path = OperationPath::Sftp(target.clone());
        result.source = path.clone();
        result.destination = Some(path.clone());

        if self.inspect(&path).await?.is_some() {
            return Err(safety::changed("SFTP destination already exists"));
        }
        if self.plan.operation == Operation::CreateFile {
            return T::create_empty(self, &target, result).await;
        }
        self.create_standalone_directory(&target, &path, result)
            .await
    }

    async fn create_standalone_directory(
        &mut self,
        target: &SftpPath,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        cancellable(self.cancel, |cancelled| {
            self.session.mkdir(target.as_bytes(), None, cancelled)
        })
        .await
        .map_err(|error| {
            self.mutation_failure(error, SftpRecoveryPhase::DirectoryCreation, None, result)
        })?;
        if !matches!(self.inspect(path).await, Ok(Some(item)) if item.entry.may_recurse()) {
            return Err(self.mutation_failure(
                SftpMutation::OutcomeUnknown {
                    operation: "SFTP MKDIR verification",
                    error: io::Error::other(
                        "Creation acknowledged but the directory could not be verified",
                    ),
                },
                SftpRecoveryPhase::DirectoryCreation,
                Some(SftpRecoveryPhase::DirectoryCreation),
                result,
            ));
        }
        result.created_directory = true;
        Ok(())
    }

    pub(super) async fn mutate_operand(
        &mut self,
        approved: &Entry,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        match self.plan.operation {
            Operation::Delete => self.delete_root(path, result).await,
            Operation::Trash => self.trash_root(path, result).await,
            _ => self.mutate_entry(approved, path, result).await,
        }
    }

    async fn mutate_entry(
        &mut self,
        approved: &Entry,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.check_parents(path).await?;
        let source = self.inspect_source(path).await?;
        if approved.approval_key(true) != source.entry.approval_key(true) {
            return Err(safety::changed("Remote source changed since approval"));
        }
        match self.plan.operation {
            Operation::Rename => {
                let target = self
                    .plan
                    .operation_target(approved)?
                    .ok_or_else(|| invalid("Missing SFTP rename destination"))?;
                result.destination = Some(target.clone());
                self.rename_entry(&source, &target, result).await
            }
            Operation::Permissions(mode) => self.change_permissions(&source, mode, result).await,
            _ => Err(invalid("Unsupported standalone SFTP operation").into()),
        }
    }

    async fn rename_entry(
        &mut self,
        source: &Item,
        proposed: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        let Some(target) = self.qualify_destination(&source.entry, proposed)? else {
            result.outcome = Outcome::Skipped;
            return Ok(());
        };
        if self.remote_alias_overlap(&source.path, &target).await? {
            return self.rename_case(source, &target, result).await;
        }
        self.attempt(source, &target, 0, result).await
    }

    async fn delete_root(&mut self, path: &OperationPath, result: &mut EntryResult) -> Result<()> {
        let OperationPath::Sftp(root) = path else {
            return Err(invalid("SFTP deletion requires a remote target").into());
        };
        let plan = self.plan;
        let preview = plan
            .preview
            .as_ref()
            .ok_or_else(|| invalid("SFTP deletion requires an approved preview"))?;
        let entries = preview
            .sftp_entries(root)
            .ok_or_else(|| safety::changed("SFTP deletion root is absent from the preview"))?;
        preview
            .validate_sftp_root(root, self.session, self.cancel)
            .await?;
        let (root_entry, children) = entries.split_last().expect("approved preview root");
        for entry in children {
            self.delete_child(entry).await?;
        }
        self.delete_entry(root_entry, result).await
    }

    async fn delete_child(
        &mut self,
        entry: &crate::operations::preview::SftpPreviewEntry,
    ) -> Result<()> {
        let kind = Item::remote(&entry.path, entry.attributes.clone())
            .entry
            .kind;
        let path = OperationPath::Sftp(entry.path.clone());
        let mut child = entry_result(path, kind);
        let outcome = self.delete_entry(entry, &mut child).await;
        let root_outcome = outcome.as_ref().map(|_| ()).map_err(|error| {
            if error.outcome == Outcome::OutcomeUnknown {
                io::Error::other("SFTP parent retained after an unconfirmed child removal").into()
            } else {
                Failure {
                    outcome: error.outcome,
                    detail: error.detail.clone(),
                }
            }
        });
        finish_result(&mut child, outcome);
        self.push_result(child);
        root_outcome
    }

    async fn delete_entry(
        &mut self,
        entry: &crate::operations::preview::SftpPreviewEntry,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.check_cancel()?;
        self.check_parents(&result.source).await?;
        cancellable(self.cancel, |cancelled| {
            self.session.remove(
                entry.path.as_bytes(),
                &entry.attributes,
                entry.link_target.as_ref(),
                entry.attributes.file_type() == FileType::Dir,
                cancelled,
            )
        })
        .await
        .map_err(|error| {
            self.mutation_failure(error, SftpRecoveryPhase::PermanentDeletion, None, result)
        })
    }

    pub(super) async fn change_permissions(
        &mut self,
        source: &Item,
        mode: u32,
        result: &mut EntryResult,
    ) -> Result<()> {
        let OperationPath::Sftp(path) = &source.path else {
            return Err(invalid("SFTP chmod requires a remote target").into());
        };
        let expected = source
            .attributes
            .as_ref()
            .expect("remote permissions source");
        cancellable(self.cancel, |cancelled| {
            self.session_for(path).chmod(
                path,
                expected,
                source.link_target.as_ref(),
                mode,
                cancelled,
            )
        })
        .await
        .map_err(|error| {
            let acknowledged = matches!(
                &error,
                SftpMutation::OutcomeUnknown {
                    operation: "SFTP chmod verification",
                    ..
                }
            );
            self.mutation_failure(
                error,
                SftpRecoveryPhase::PermissionChange,
                acknowledged.then_some(SftpRecoveryPhase::PermissionChange),
                result,
            )
        })
    }
}
