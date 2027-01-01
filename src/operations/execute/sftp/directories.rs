use super::*;
use crate::operations::execute::directory::PRIVATE_MODE;

mod traversal;

impl<T: TransferTransport> Worker<'_, T> {
    pub(in crate::operations::execute::sftp) async fn prepare_directory(
        &mut self,
        source: &Item,
        path: &OperationPath,
        previous: Option<&Item>,
        depth: usize,
        result: &mut EntryResult,
    ) -> std::result::Result<DirectoryStart, AttemptFailure> {
        let local = native_parents(&source.path, path)?;
        let target = self.create_or_merge_directory(path, previous, result).await;
        let target = match target {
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
        Ok(DirectoryStart {
            target,
            local,
            depth,
        })
    }

    async fn create_directory(
        &mut self,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> std::result::Result<Item, AttemptFailure> {
        self.check_cancel()?;
        let mut target = match path {
            OperationPath::Local(local) => {
                fs::create_dir(local).map_err(|error| {
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        AttemptFailure::Mkdir(safety::changed(&error.to_string()))
                    } else {
                        Failure::from(error).into()
                    }
                })?;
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
    ) -> std::result::Result<Item, AttemptFailure> {
        let OperationPath::Sftp(remote) = path else {
            return Err(
                Failure::from(invalid("Remote directory creation needs an SFTP path")).into(),
            );
        };
        let phase = SftpRecoveryPhase::DirectoryCreation;
        cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(remote)
                .mkdir(remote.as_bytes(), mode, cancelled)
        })
        .await
        .map_err(|failure| self.mkdir_failure(failure, result))?;
        result.destination_committed = true;
        result.created_directory = true;
        self.inspect_directory(path)
            .await
            .inspect_err(|_| {
                result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
                    stage: None,
                    phase,
                    last_acknowledged: Some(phase),
                    writer: SftpWriterState::Absent,
                    acknowledged_bytes: 0,
                    receipt: SftpReceipt {
                        last_acknowledged: Some(SftpRequest::Mkdir),
                        issues: vec![(
                            SftpRequest::InspectDirectory,
                            crate::ssh::SftpRequestIssue::ObservationFailed,
                        )],
                        ..Default::default()
                    },
                })));
            })
            .map_err(AttemptFailure::from)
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
            result.source_removal_failed(error);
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
        let mut result = EntryResult::new(source.path.clone(), EntryKind::File);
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
