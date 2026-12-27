use super::*;
use crate::operations::execute::{apply_conflict, modified_order};

pub(super) enum AttemptFailure {
    Mkdir(Failure),
    Other(Failure),
}

impl From<Failure> for AttemptFailure {
    fn from(error: Failure) -> Self {
        Self::Other(error)
    }
}

impl From<AttemptFailure> for Failure {
    fn from(error: AttemptFailure) -> Self {
        match error {
            AttemptFailure::Mkdir(error) | AttemptFailure::Other(error) => error,
        }
    }
}

pub(super) struct ResolvedDestination {
    pub(super) target: OperationPath,
    pub(super) previous: Option<Item>,
    pub(super) qualified: bool,
}

impl ResolvedDestination {
    fn new(target: OperationPath, previous: Option<Item>) -> Self {
        Self {
            target,
            previous,
            qualified: false,
        }
    }
}

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn review_destination_name(
        &mut self,
        source: &Entry,
        parent: &OperationPath,
        error: io::Error,
    ) -> Result<Option<OperationPath>> {
        self.check_cancel()?;
        let text = if source.may_recurse() {
            "renamed-folder"
        } else {
            "renamed-file"
        };
        let decision = (self.notify)(Event::DestinationName {
            source: Box::new(source.clone()),
            reason: error.to_string(),
            text: text.into(),
            win32_remote: matches!(parent, OperationPath::Sftp(_)),
            editor: Default::default(),
        });
        self.check_cancel()?;
        match decision {
            Decision::RenameDestination(name) => {
                let path = renamed_child(parent, &name)?;
                self.check_retry_reservation(&path).await?;
                self.reserve_destination(path, "Renamed destination claimed by another job")
                    .map(Some)
            }
            Decision::Cancel => {
                self.cancel.store(true, Ordering::Relaxed);
                self.check_cancel()?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(super) async fn qualify_destination(
        &mut self,
        source: &Entry,
        destination: &OperationPath,
    ) -> Result<Option<OperationPath>> {
        let OperationPath::Sftp(path) = destination else {
            return Ok(Some(destination.clone()));
        };
        if !self.endpoints.for_path(path).is_win32_openssh() {
            return Ok(Some(destination.clone()));
        }
        let reason = match std::str::from_utf8(path.filename()) {
            Ok(name) => crate::fs::win32_name_error(name),
            Err(_) => Some("Win32 OpenSSH requires Unicode filenames"),
        };
        let Some(reason) = reason else {
            return Ok(Some(destination.clone()));
        };
        let parent = path
            .parent()
            .ok_or_else(|| invalid("Missing SFTP destination directory"))?;
        self.review_destination_name(source, &OperationPath::Sftp(parent), invalid(reason))
            .await
    }

    pub(super) async fn attempt(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        let directory = self
            .attempt_step(source, destination, depth, result)
            .await?;
        if let Some(start) = directory {
            self.directory(source, start, result).await?;
        }
        Ok(())
    }

    pub(super) async fn attempt_step(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<Option<DirectoryStart>> {
        result.destination = Some(destination.clone());
        same_endpoint::require_distinct(&source.path, destination)?;
        let Some(resolved) = self.resolve(source, destination, depth).await? else {
            result.outcome = Outcome::Skipped;
            return Ok(None);
        };
        let target = &resolved.target;
        let occupied = resolved.previous.is_some();
        let failure = match self
            .transfer_resolved(source, &resolved, depth, result)
            .await
        {
            Ok(directory) => return Ok(directory),
            Err(failure) => failure,
        };
        if !can_review_conflict(occupied, result, &failure) {
            return Err(failure.into());
        }
        let contender = self.recheck_collision(target, failure).await?;

        // A contender took the approved new name. Return to the usual conflict
        // flow once, with fresh evidence and no unsettled stage.
        result.bytes = 0;
        result.checksum_verified = false;
        result.detail.clear();
        let Some(resolved) = self
            .resolve_observed(source, target, Some(contender), depth)
            .await?
        else {
            result.outcome = Outcome::Skipped;
            return Ok(None);
        };
        self.transfer_resolved(source, &resolved, depth, result)
            .await
            .map_err(Failure::from)
    }

    async fn recheck_collision(
        &mut self,
        target: &OperationPath,
        failure: AttemptFailure,
    ) -> Result<Item> {
        match self.inspect(target).await {
            Ok(Some(contender)) => Ok(contender),
            Ok(None) => Err(failure.into()),
            Err(observation) => match failure {
                AttemptFailure::Mkdir(mut rejection) => {
                    // inspect already applies the typed remote stop policy.
                    if observation.outcome == Outcome::Cancelled {
                        rejection.outcome = Outcome::Cancelled;
                    }
                    Err(rejection)
                }
                AttemptFailure::Other(_) => Err(observation),
            },
        }
    }

    async fn resolve(
        &mut self,
        source: &Item,
        target: &OperationPath,
        depth: usize,
    ) -> Result<Option<ResolvedDestination>> {
        let previous = self.inspect(target).await?;
        self.resolve_observed(source, target, previous, depth).await
    }

    async fn resolve_observed(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Option<Item>,
        depth: usize,
    ) -> Result<Option<ResolvedDestination>> {
        if let Some(directory) = self.plan.retained_directory(&source.path, target) {
            return retained_directory(target, previous, directory);
        }
        self.check_retry_destination(target, previous.is_some(), false)
            .await?;
        let Some(previous) = previous else {
            return Ok(Some(ResolvedDestination::new(target.clone(), None)));
        };
        self.resolve_occupied(source, target, previous, depth).await
    }

    async fn resolve_occupied(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Item,
        depth: usize,
    ) -> Result<Option<ResolvedDestination>> {
        if matches!(self.cached_policy(source, &previous), Some(Decision::Skip)) {
            self.check_cancel()?;
            return Ok(None);
        }
        let merge = self.plan.operation != Operation::Rename
            && source.entry.may_recurse()
            && previous.entry.may_recurse();
        if merge || self.cached_replace(source, &previous) {
            return self.resolve_automatic(source, previous, depth).await;
        }
        let committed = if self.committed_destinations.contains(target) {
            true
        } else {
            let evidence = self.fresh_alias_evidence(&previous, None).await?;
            self.published_destination(&previous, &evidence).await?
        };
        self.choose_destination(source, target, previous, committed)
            .await
    }

    async fn resolve_automatic(
        &mut self,
        source: &Item,
        previous: Item,
        depth: usize,
    ) -> Result<Option<ResolvedDestination>> {
        let target = previous.path.clone();
        // No approval wait for automatic replacement. Take provenance evidence
        // after qualification and carry this decision directly into mutation.
        if !self.committed_destinations.contains(&target)
            && !self
                .qualify_resolved(source, &target, Some(&previous), depth)
                .await?
        {
            self.check_cancel()?;
            return Ok(Some(ResolvedDestination {
                target,
                previous: Some(previous),
                qualified: true,
            }));
        }
        self.choose_destination(source, &target, previous, true)
            .await
    }

    fn cached_policy(&self, source: &Item, previous: &Item) -> Option<&Decision> {
        let class = (source.entry.kind, previous.entry.kind);
        self.policies
            .iter()
            .find(|(key, _)| *key == class)
            .map(|(_, policy)| policy)
    }

    fn cached_replace(&self, source: &Item, previous: &Item) -> bool {
        match self.cached_policy(source, previous) {
            Some(Decision::Replace) => true,
            Some(Decision::Newer) => {
                modified_order(&source.entry, &previous.entry, super::payload::sftp_time)
                    == Some(std::cmp::Ordering::Greater)
            }
            _ => false,
        }
    }

    pub(super) async fn qualify_resolved(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Option<&Item>,
        depth: usize,
    ) -> Result<bool> {
        self.validate_transfer_source(source, depth).await?;
        self.check_parents(target).await?;
        let retained_directory = self.plan.retained_directory(&source.path, target).is_some();
        self.check_retry_destination(target, previous.is_some(), retained_directory)
            .await?;
        let evidence = match previous {
            Some(previous) => self.fresh_alias_evidence(previous, Some(source)).await?,
            None => aliases::Evidence::default(),
        };
        self.require_unaliased(source, target, previous, &evidence)
            .await?;
        match previous {
            Some(_) if retained_directory => Ok(false),
            Some(previous) => self.published_destination(previous, &evidence).await,
            None => Ok(self.committed_destinations.contains(target)),
        }
    }

    async fn choose_destination(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Item,
        committed: bool,
    ) -> Result<Option<ResolvedDestination>> {
        let age = modified_order(&source.entry, &previous.entry, super::payload::sftp_time);
        let decision = if committed {
            protected_conflict(self.notify, source, &previous)
        } else {
            conflict_decision(
                &mut self.policies,
                self.notify,
                &source.entry,
                &previous.entry,
                age.is_some(),
                Some([&source.path, &previous.path]),
            )
        };
        match apply_conflict(decision, age, self.cancel)? {
            Decision::Replace => Ok(Some(ResolvedDestination::new(
                target.clone(),
                Some(previous),
            ))),
            Decision::KeepBoth => Ok(Some(ResolvedDestination::new(
                self.keep_both(target).await?,
                None,
            ))),
            _ => Ok(None),
        }
    }

    async fn keep_both(&mut self, target: &OperationPath) -> Result<OperationPath> {
        let candidate = match target {
            OperationPath::Local(path) => OperationPath::Local(keep_both(path)?),
            OperationPath::Sftp(path) => self.keep_both_remote(path).await?,
        };
        self.check_retry_reservation(&candidate).await?;
        self.reserve_destination(candidate, "Keep-both destination claimed by another job")
    }

    fn reserve_destination(
        &mut self,
        destination: OperationPath,
        reason: &str,
    ) -> Result<OperationPath> {
        if !matches!(
            (self.notify)(Event::ReserveDestination(destination.clone())),
            Decision::Replace
        ) {
            return Err(safety::changed(reason));
        }
        Ok(destination)
    }

    async fn keep_both_remote(&mut self, path: &SftpPath) -> Result<OperationPath> {
        let parent = path
            .parent()
            .ok_or_else(|| invalid("Missing destination directory"))?;
        let listing = cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(&parent)
                .list(parent.as_bytes(), cancelled)
        })
        .await;
        let names: HashSet<Vec<u8>> = match listing {
            Ok(entries) => entries
                .filter_map(|(entry, _)| entry.remote_name().map(<[u8]>::to_vec))
                .collect(),
            Err(error) if listing_unavailable(&error) => {
                return self
                    .keep_both_remote_unlisted(&parent, path.filename())
                    .await;
            }
            Err(error) => return Err(self.remote_error(error)),
        };
        self.keep_both_remote_listed(&parent, path.filename(), &names)
            .await
    }

    async fn keep_both_remote_listed(
        &mut self,
        parent: &SftpPath,
        filename: &[u8],
        names: &HashSet<Vec<u8>>,
    ) -> Result<OperationPath> {
        for number in 1..=10_000 {
            self.check_cancel()?;
            let mut name = filename.to_vec();
            name.extend_from_slice(format!(" (copy {number})").as_bytes());
            if names.contains(&name) {
                continue;
            }
            let candidate = OperationPath::Sftp(parent.child(&name)?);
            if self.inspect(&candidate).await?.is_none() {
                return Ok(candidate);
            }
        }
        Err(invalid("Keep-both namespace exhausted").into())
    }

    async fn keep_both_remote_unlisted(
        &mut self,
        parent: &SftpPath,
        filename: &[u8],
    ) -> Result<OperationPath> {
        let name = cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(parent)
                .vacant_copy_name(parent.as_bytes(), filename, cancelled)
        })
        .await
        .map_err(|error| self.remote_error(error))?
        .ok_or_else(|| invalid("Keep-both namespace exhausted"))?;
        Ok(OperationPath::Sftp(parent.child(&name)?))
    }
}

fn listing_unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
    )
}

fn retained_directory(
    target: &OperationPath,
    current: Option<Item>,
    directory: &crate::operations::RetryDirectory,
) -> Result<Option<ResolvedDestination>> {
    let valid = match (&current, &directory.observed) {
        (Some(current), Some(expected)) if current.entry.may_recurse() => match target {
            OperationPath::Local(_) => safety::revalidate(expected, false).is_ok(),
            OperationPath::Sftp(_) => {
                expected.approval_key(true) == current.entry.approval_key(true)
            }
        },
        _ => false,
    };
    if !valid {
        return Err(safety::changed(
            "Original transfer directory changed or is unavailable; review the destination before starting a new transfer",
        ));
    }
    Ok(Some(ResolvedDestination::new(target.clone(), current)))
}

fn renamed_child(parent: &OperationPath, name: &str) -> Result<OperationPath> {
    if let Some(error) =
        crate::operations::destination_name_error(name, matches!(parent, OperationPath::Sftp(_)))
    {
        return Err(invalid(error).into());
    }
    Ok(match parent {
        OperationPath::Local(parent) => OperationPath::Local(parent.join(name)),
        OperationPath::Sftp(parent) => OperationPath::Sftp(parent.child(name.as_bytes())?),
    })
}

fn protected_conflict(
    notify: &mut dyn FnMut(Event) -> Decision,
    source: &Item,
    previous: &Item,
) -> Decision {
    let decision = notify(Event::Conflict {
        source: Box::new(source.entry.clone()),
        destination: Box::new(previous.entry.clone()),
        paths: Some(Box::new([source.path.clone(), previous.path.clone()])),
        replace_available: false,
        newer_available: false,
    });
    match decision {
        Decision::KeepBoth | Decision::Cancel => decision,
        _ => Decision::Skip,
    }
}

fn can_review_conflict(occupied: bool, result: &EntryResult, failure: &AttemptFailure) -> bool {
    !occupied
        && !result.created_directory
        && result.recovery.is_none()
        && match failure {
            AttemptFailure::Mkdir(_) => true,
            AttemptFailure::Other(error) => error.outcome == Outcome::Changed,
        }
}

#[cfg(test)]
mod tests {
    use super::super::payload::sftp_time;
    use super::*;
    use std::{cmp::Ordering as Age, time::SystemTime};

    #[test]
    fn newer_uses_the_common_sftp_timestamp_precision() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, b"file").unwrap();
        let mut native = crate::fs::inspect(&path);
        let mut remote = native.clone();
        let epoch = SystemTime::UNIX_EPOCH;
        remote.modified = Some(epoch + Duration::from_secs(42));
        native.modified = Some(epoch + Duration::from_millis(42_999));
        assert_eq!(
            modified_order(&native, &remote, sftp_time),
            Some(Age::Equal)
        );
        native.modified = Some(epoch + Duration::from_secs(43));
        assert_eq!(
            modified_order(&native, &remote, sftp_time),
            Some(Age::Greater)
        );
        native.modified = Some(epoch - Duration::from_secs(1));
        assert_eq!(modified_order(&native, &remote, sftp_time), None);
    }
}
