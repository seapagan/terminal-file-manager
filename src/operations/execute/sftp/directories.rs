use super::*;
use crate::operations::execute::directory::PRIVATE_MODE;

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn directory(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        previous: Option<&Item>,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        let local = native_parents(&source.path, destination)?;
        let mut target = match self
            .create_or_merge_directory(destination, previous, result)
            .await
        {
            Ok(target) => target,
            Err(error) => {
                if result.created_directory {
                    result.retry_directory = Some(Box::new(crate::operations::RetryDirectory {
                        observed: None,
                        finalize: true,
                    }));
                }
                return Err(error);
            }
        };
        let retained = self.plan.retained_directory(&source.path, destination);
        result.destination_committed |=
            retained.is_some() && self.plan.committed_destinations.contains(destination);
        let mut finalize =
            result.created_directory || retained.is_some_and(|directory| directory.finalize);
        let transfer = self
            .finish_directory_transfer(source, &mut target, (depth, local), &mut finalize, result)
            .await;
        if transfer.is_err() || !result.outcome.successful() {
            let observed = self.directory_checkpoint(&target).await;
            result.retry_directory = Some(Box::new(crate::operations::RetryDirectory {
                observed,
                finalize,
            }));
        }
        transfer
    }

    async fn finish_directory_transfer(
        &mut self,
        source: &Item,
        target: &mut Item,
        scope: (usize, Option<Parents>),
        finalize: &mut bool,
        result: &mut EntryResult,
    ) -> Result<()> {
        let (depth, local) = scope;
        let complete = match &source.path {
            OperationPath::Local(path) => self.local_children(source, target, path, depth).await?,
            OperationPath::Sftp(path) => self.remote_children(source, target, path, depth).await?,
        };
        if !complete || self.stopped() {
            return Err(safety::changed(
                "Child transfer incomplete; source directory retained",
            ));
        }
        if *finalize {
            self.finish_directory(source, target, local.as_ref(), result)
                .await?;
            *finalize = false;
        }
        self.remove_after_commit(source, target, &local, result)
            .await
    }

    async fn directory_checkpoint(&mut self, target: &Item) -> Option<Entry> {
        match &target.path {
            OperationPath::Local(_) => Some(target.entry.clone()),
            OperationPath::Sftp(_) => {
                let current = self.inspect(&target.path).await.ok()??;
                (current.entry.may_recurse()
                    && target.entry.approval_key(false) == current.entry.approval_key(false))
                .then_some(current.entry)
            }
        }
    }

    async fn create_or_merge_directory(
        &mut self,
        destination: &OperationPath,
        previous: Option<&Item>,
        result: &mut EntryResult,
    ) -> Result<Item> {
        match previous {
            Some(target) if target.entry.may_recurse() => Ok(target.clone()),
            Some(_) => Err(invalid(
                "File/directory replacement unsupported; choose Keep both or Skip",
            )
            .into()),
            None => self.create_directory(destination, result).await,
        }
    }

    async fn local_children(
        &mut self,
        source: &Item,
        target: &Item,
        path: &std::path::Path,
        depth: usize,
    ) -> Result<bool> {
        let mut complete = true;
        for child in fs::read_dir(path)? {
            let path = child?.path();
            let child = Item::local(&path, crate::fs::inspect(&path));
            complete &= self.child(source, target, child, depth).await?;
            if self.stopped() {
                break;
            }
        }
        Ok(complete)
    }

    async fn remote_children(
        &mut self,
        source: &Item,
        target: &Item,
        path: &SftpPath,
        depth: usize,
    ) -> Result<bool> {
        let children = cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(path)
                .list(path.as_bytes(), cancelled)
        })
        .await
        .map_err(|error| self.remote_error(error))?;
        let mut complete = true;
        for (entry, attributes) in children {
            let raw = entry.remote.as_ref().expect("remote listing");
            if matches!(raw.name.as_bytes(), b"." | b"..") {
                continue;
            }
            let child_path = path.listed_child(raw)?;
            let exact = OperationPath::Sftp(child_path.clone());
            if self.plan.already_transferred(&exact) {
                continue;
            }
            let item = match self.listed_source(&child_path, &entry, attributes).await {
                Ok(item) => item,
                Err(error) => {
                    let mut result = entry_result(exact, entry.kind);
                    finish_result(&mut result, Err(error));
                    self.push_result(result);
                    complete = false;
                    if self.stopped() {
                        break;
                    }
                    continue;
                }
            };
            complete &= self.child(source, target, item, depth).await?;
            if self.stopped() {
                break;
            }
        }
        Ok(complete)
    }

    async fn child(
        &mut self,
        source: &Item,
        target: &Item,
        child: Item,
        depth: usize,
    ) -> Result<bool> {
        self.check_cancel()?;
        if self.plan.already_transferred(&child.path) {
            return Ok(true);
        }
        if self.plan.sftp.as_ref().map(|plan| plan.route) != Some(SftpRoute::Download) {
            self.validate(source, false).await?;
        }
        self.validate(target, false).await?;
        let destination = if let Some(retained) = self.plan.retry_targets.get(&child.path) {
            Ok(retained.path.clone())
        } else {
            child_destination(target, &child)
        };
        let destination = match (destination, &target.path) {
            (Err(error), OperationPath::Local(parent)) => self.review_destination_name(
                &child.entry,
                &OperationPath::Local(parent.clone()),
                error,
            ),
            (candidate, _) => candidate.map(Some).map_err(Into::into),
        };
        match destination {
            Ok(None) => {
                let mut result = entry_result(child.path, child.entry.kind);
                result.outcome = Outcome::Skipped;
                self.push_result(result);
                Ok(false)
            }
            Ok(Some(destination)) => Ok(self.entry(&child, &destination, depth + 1).await),
            Err(error) => {
                let mut result = entry_result(child.path, child.entry.kind);
                finish_result(&mut result, Err(error));
                self.push_result(result);
                Ok(false)
            }
        }
    }

    async fn create_directory(
        &mut self,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<Item> {
        self.check_cancel()?;
        let mut target = match path {
            OperationPath::Local(local) => {
                fs::create_dir(local)?;
                result.destination_committed = true;
                result.created_directory = true;
                self.inspect_directory(path).await?
            }
            OperationPath::Sftp(_) => {
                self.create_remote_directory(path, Some(PRIVATE_MODE), result)
                    .await?
            }
        };
        if matches!(path, OperationPath::Sftp(_))
            && target.entry.mode.is_some_and(|mode| mode & 0o077 != 0)
        {
            // Some servers ignore MKDIR attributes. Keep the empty directory
            // out of use until the guarded permission change is verified.
            self.set_remote_directory_mode(&mut target, PRIVATE_MODE, result)
                .await?;
        }
        Ok(target)
    }

    pub(super) async fn create_remote_directory(
        &mut self,
        path: &OperationPath,
        mode: Option<u32>,
        result: &mut EntryResult,
    ) -> Result<Item> {
        let OperationPath::Sftp(remote) = path else {
            return Err(invalid("Remote directory creation needs an SFTP path").into());
        };
        let phase = SftpRecoveryPhase::DirectoryCreation;
        cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(remote)
                .mkdir(remote.as_bytes(), mode, cancelled)
        })
        .await
        .map_err(|error| self.mutation_failure(error, phase, None, result))?;
        result.destination_committed = true;
        result.created_directory = true;
        self.inspect_directory(path).await.inspect_err(|_| {
            result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
                stage: None,
                phase,
                last_acknowledged: Some(phase),
                writer: SftpWriterState::Absent,
                acknowledged_bytes: 0,
                receipt: SftpReceipt {
                    write_window: None,
                    last_acknowledged: Some(SftpRequest::Mkdir),
                    issues: vec![(
                        SftpRequest::InspectDirectory,
                        crate::ssh::SftpRequestIssue::ObservationFailed,
                    )],
                },
            })));
        })
    }

    async fn inspect_directory(&mut self, path: &OperationPath) -> Result<Item> {
        self.inspect(path)
            .await?
            .filter(|item| item.entry.may_recurse())
            .ok_or_else(|| safety::changed("Created directory could not be verified"))
    }

    async fn finish_directory(
        &mut self,
        source: &Item,
        target: &mut Item,
        native: Option<&Parents>,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.validate(source, false).await?;
        self.check_cancel()?;
        match &target.path {
            OperationPath::Local(_) => {
                native.expect("native destination").validate()?;
                safety::revalidate(&target.entry, false)
            }
            OperationPath::Sftp(_) => {
                self.finish_remote_directory_mode(source, target, result)
                    .await
            }
        }
    }

    async fn finish_remote_directory_mode(
        &mut self,
        source: &Item,
        target: &mut Item,
        result: &mut EntryResult,
    ) -> Result<()> {
        let Some(mode) = source.entry.mode.map(|mode| mode & 0o7777) else {
            result.detail = "Source directory has no transferable POSIX permissions.".into();
            return Ok(());
        };
        if target.entry.mode.map(|mode| mode & 0o7777) == Some(mode) {
            return Ok(());
        }
        let mut current = self
            .inspect(&target.path)
            .await?
            .ok_or_else(|| safety::changed("Transfer directory disappeared before chmod"))?;
        if !same_named_permissions(
            target.attributes.as_ref().expect("remote directory"),
            current.attributes.as_ref().expect("remote directory"),
        ) {
            return Err(safety::changed("Transfer directory changed before chmod"));
        }
        self.set_remote_directory_mode(&mut current, mode, result)
            .await?;
        *target = current;
        Ok(())
    }

    async fn set_remote_directory_mode(
        &mut self,
        target: &mut Item,
        mode: u32,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.change_permissions(target, mode, result).await?;
        let permissions = target.entry.mode.map(|old| old & !0o7777 | mode);
        target
            .attributes
            .as_mut()
            .expect("remote directory")
            .permissions = permissions;
        target.entry.mode = permissions;
        Ok(())
    }

    pub(super) async fn remove_after_commit(
        &mut self,
        source: &Item,
        committed: &Item,
        local: &Option<Parents>,
        result: &mut EntryResult,
    ) -> Result<()> {
        if self.plan.operation != Operation::Move {
            return Ok(());
        }
        self.progress(source, &committed.path, Stage::Removing, result.bytes);
        let directory = source.entry.may_recurse();
        let prior = result.recovery.take();
        let removal = match local.as_ref().map_or(Ok(()), Parents::validate) {
            Ok(()) => {
                self.remove_source(source, committed, directory, local.as_ref(), result)
                    .await
            }
            Err(error) => Err(error),
        };
        result.recovery = match (prior, result.recovery.take()) {
            (Some(Recovery::Sftp(cleanup)), Some(removal)) => Some(Recovery::Move {
                cleanup,
                removal: Box::new(removal),
            }),
            (prior, removal) => removal.or(prior),
        };
        if let Err(error) = removal {
            result.outcome = if error.outcome == Outcome::OutcomeUnknown {
                Outcome::OutcomeUnknown
            } else {
                Outcome::CopiedSourceRetained
            };
            payload::note(result, &error.detail);
        }
        Ok(())
    }

    async fn remove_source(
        &mut self,
        source: &Item,
        target: &Item,
        directory: bool,
        local: Option<&Parents>,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.check_cancel()?;
        self.check_parents(&target.path).await?;
        self.validate(target, !directory).await?;
        self.validate(source, !directory).await?;
        self.check_cancel()?;
        match &source.path {
            OperationPath::Local(_) => remove_native(
                source,
                directory,
                local.expect("native source parents"),
                result,
            ),
            OperationPath::Sftp(path) => cancellable(self.cancel, |cancelled| {
                self.endpoints.for_path(path).remove(
                    path.as_bytes(),
                    source.attributes.as_ref().expect("remote source"),
                    source.link_target.as_ref(),
                    directory,
                    cancelled,
                )
            })
            .await
            .map_err(|error| {
                self.mutation_failure(
                    error,
                    SftpRecoveryPhase::SourceRemoval,
                    Some(SftpRecoveryPhase::Publication),
                    result,
                )
            }),
        }
    }
}

fn child_destination(target: &Item, child: &Item) -> io::Result<OperationPath> {
    match &target.path {
        OperationPath::Local(path) => {
            backend::download_target(path, child.entry.remote.as_ref().expect("download child"))
                .map(OperationPath::Local)
        }
        OperationPath::Sftp(path) => backend::protocol_name(&child.entry)
            .and_then(|name| path.child(name))
            .map(OperationPath::Sftp),
    }
}

fn remove_native(
    source: &Item,
    directory: bool,
    parents: &Parents,
    result: &mut EntryResult,
) -> Result<()> {
    let error = if directory {
        safety::acknowledged_remove(&source.entry, |path| fs::remove_dir(path))
    } else {
        safety::acknowledged_remove(&source.entry, |path| {
            super::super::staging::remove_leaf(path)?;
            #[cfg(test)]
            if LOSE_NATIVE_REMOVE_REPLY.take().as_deref() == Some(path) {
                return Err(io::Error::other(
                    "fixture lost native removal acknowledgement",
                ));
            }
            Ok(())
        })
    };
    if error
        .as_ref()
        .is_err_and(|error| error.outcome == Outcome::OutcomeUnknown)
    {
        result.recovery = Some(Recovery::Native(Box::new(
            crate::operations::recovery::NativeRecovery::source_removal(&source.entry, parents),
        )));
    }
    error
}

#[cfg(test)]
thread_local! {
    pub(super) static LOSE_NATIVE_REMOVE_REPLY: std::cell::Cell<Option<std::path::PathBuf>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn lost_native_removal_preserves_native_source_and_remote_destination() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source");
        fs::write(&path, b"already published").unwrap();
        let source = Item::local(&path, crate::fs::inspect(&path));
        let parents = Parents::capture(&path).unwrap();
        let remote = super::super::tests::recovery_destination();
        let mut result = entry_result(source.path.clone(), EntryKind::File);
        result.destination = Some(OperationPath::Sftp(remote.clone()));
        result.destination_committed = true;
        fs::remove_file(&path).unwrap();

        let error = remove_native(&source, false, &parents, &mut result).unwrap_err();
        assert_eq!(error.outcome, Outcome::OutcomeUnknown);
        let Some(Recovery::Native(evidence)) = result.recovery.as_ref() else {
            panic!("native source removal requires native recovery");
        };
        assert_eq!(evidence.source.as_ref().unwrap().local_path(), &path);
        assert!(evidence.destination.is_none());
        assert_eq!(result.destination, Some(OperationPath::Sftp(remote)));
        assert!(!path.exists());
    }
}
