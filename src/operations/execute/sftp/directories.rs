use super::*;
#[cfg(unix)]
use crate::operations::execute::directory::set_directory_permissions;
use crate::operations::execute::directory::{
    PRIVATE_MODE, create_directory as create_native_directory,
};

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
        let mut target = self
            .create_or_merge_directory(source, destination, previous, result)
            .await?;
        let complete = match &source.path {
            OperationPath::Local(path) => self.local_children(source, &target, path, depth).await?,
            OperationPath::Sftp(path) => self.remote_children(source, &target, path, depth).await?,
        };
        if !complete || self.stopped() {
            return Err(safety::changed(
                "Child transfer incomplete; source directory retained",
            ));
        }
        if result.created_directory {
            self.finish_directory_permissions(source, &mut target, local.as_ref(), result)
                .await?;
        }
        self.remove_after_commit(source, &target, &local, result)
            .await
    }

    async fn create_or_merge_directory(
        &mut self,
        source: &Item,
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
            None => self.create_directory(source, destination, result).await,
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
            self.session_for(path).list(path.as_bytes(), cancelled)
        })
        .await
        .map_err(|error| self.remote_error(error))?;
        let mut complete = true;
        for entry in children {
            let raw = entry.remote.as_ref().expect("remote listing");
            if matches!(raw.name.as_bytes(), b"." | b"..") {
                continue;
            }
            let exact = path.listed_child(raw)?;
            let item = match self
                .inspect_source(&OperationPath::Sftp(exact.clone()))
                .await
            {
                Ok(item) => item,
                Err(error) => {
                    let mut result = entry_result(OperationPath::Sftp(exact), entry.kind);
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
        self.validate(source, false).await?;
        self.validate(target, false).await?;
        let destination = match &target.path {
            OperationPath::Local(path) => {
                backend::download_target(path, child.entry.remote.as_ref().expect("download child"))
                    .map(OperationPath::Local)
            }
            OperationPath::Sftp(path) => backend::protocol_name(&child.entry)
                .and_then(|name| path.child(name))
                .map(OperationPath::Sftp),
        };
        match destination {
            Ok(destination) => Ok(self.entry(&child, &destination, depth + 1).await),
            Err(error) => {
                let mut result = entry_result(child.path, child.entry.kind);
                finish_result(&mut result, Err(error.into()));
                self.push_result(result);
                Ok(false)
            }
        }
    }

    async fn create_directory(
        &mut self,
        source: &Item,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<Item> {
        self.check_cancel()?;
        match path {
            OperationPath::Local(path) => {
                if cfg!(windows) && source.entry.mode.is_none_or(|mode| mode & 0o055 != 0o055) {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Cannot preserve restricted SFTP directory access on this native platform",
                    )
                    .into());
                }
                create_native_directory(path)?;
            }
            OperationPath::Sftp(path) => {
                cancellable(self.cancel, |cancelled| {
                    self.session_for(path)
                        .mkdir(path.as_bytes(), Some(PRIVATE_MODE), cancelled)
                })
                .await
                .map_err(|error| {
                    self.mutation_failure(error, SftpRecoveryPhase::DirectoryCreation, None, result)
                })?;
            }
        }
        result.created_directory = true;
        self.private_directory(path, result).await
    }

    async fn private_directory(
        &mut self,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<Item> {
        let mut target = self
            .inspect(path)
            .await?
            .filter(|entry| entry.entry.may_recurse())
            .ok_or_else(|| safety::changed("Created directory changed before traversal"))?;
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

    async fn finish_directory_permissions(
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
                safety::revalidate(&target.entry, false)?;
                #[cfg(unix)]
                set_directory_permissions(&source.entry, &mut target.entry)?;
                #[cfg(windows)]
                {
                    result.detail =
                        "Unix directory permissions cannot be preserved on this native platform."
                            .into();
                }
            }
            OperationPath::Sftp(_) => {
                self.finish_remote_directory_mode(source, target, result)
                    .await?;
            }
        }
        Ok(())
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
        let removal = match local.as_ref().map_or(Ok(()), Parents::validate) {
            Ok(()) => {
                self.remove_source(source, committed, directory, result)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = removal {
            result.outcome = if error.outcome == Outcome::OutcomeUnknown {
                Outcome::OutcomeUnknown
            } else {
                Outcome::CopiedSourceRetained
            };
            result.detail = error.detail;
        }
        Ok(())
    }

    async fn remove_source(
        &mut self,
        source: &Item,
        target: &Item,
        directory: bool,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.check_cancel()?;
        self.check_parents(&target.path).await?;
        self.validate(target, !directory).await?;
        self.validate(source, !directory).await?;
        self.check_cancel()?;
        match &source.path {
            OperationPath::Local(_) => remove_native(source, directory, result),
            OperationPath::Sftp(path) => cancellable(self.cancel, |cancelled| {
                self.session_for(path).remove(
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

fn remove_native(source: &Item, directory: bool, result: &mut EntryResult) -> Result<()> {
    let error = if directory {
        safety::acknowledged_remove(&source.entry, |path| fs::remove_dir(path))
    } else {
        safety::acknowledged_remove(&source.entry, super::super::staging::remove_leaf)
    };
    if error
        .as_ref()
        .is_err_and(|error| error.outcome == Outcome::OutcomeUnknown)
    {
        result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
            stage: None,
            phase: SftpRecoveryPhase::SourceRemoval,
            last_acknowledged: Some(SftpRecoveryPhase::Publication),
            writer: SftpWriterState::Absent,
            acknowledged_bytes: result.bytes,
        })));
    }
    error
}
