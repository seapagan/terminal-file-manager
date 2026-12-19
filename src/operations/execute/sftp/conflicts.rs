use super::*;
use std::{cmp::Ordering as Age, time::SystemTime};

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) fn rename_download(
        &mut self,
        source: &Entry,
        parent: &std::path::Path,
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
            editor: Default::default(),
        });
        self.check_cancel()?;
        match decision {
            Decision::RenameDestination(name) => {
                if let Some(error) = crate::operations::file_name_error(name.as_ref()) {
                    return Err(invalid(error).into());
                }
                let path = OperationPath::Local(parent.join(name));
                if !matches!(
                    (self.notify)(Event::ReserveDestination(path.clone())),
                    Decision::Replace
                ) {
                    return Err(safety::changed(
                        "Renamed destination claimed by another job",
                    ));
                }
                Ok(Some(path))
            }
            Decision::Cancel => {
                self.cancel.store(true, Ordering::Relaxed);
                self.check_cancel()?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(super) async fn attempt(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        same_endpoint::require_distinct(&source.path, destination)?;
        let Some((target, previous)) = self.resolve(source, destination).await? else {
            result.outcome = Outcome::Skipped;
            return Ok(());
        };
        let attempt = self
            .transfer_resolved(source, target.clone(), previous.as_ref(), depth, result)
            .await;
        if !can_review_conflict(previous.as_ref(), result, &attempt)
            || self.inspect(&target).await?.is_none()
        {
            return attempt;
        }

        // A contender took the approved new name. Return to the usual conflict
        // flow once, with fresh evidence and no unsettled stage.
        result.bytes = 0;
        result.checksum_verified = false;
        result.detail.clear();
        let Some((target, previous)) = self.resolve(source, &target).await? else {
            result.outcome = Outcome::Skipped;
            return Ok(());
        };
        self.transfer_resolved(source, target, previous.as_ref(), depth, result)
            .await
    }

    pub(super) async fn resolve(
        &mut self,
        source: &Item,
        target: &OperationPath,
    ) -> Result<Option<(OperationPath, Option<Item>)>> {
        let Some(previous) = self.inspect(target).await? else {
            return Ok(Some((target.clone(), None)));
        };
        let committed = self.committed_destinations.contains(target);
        if !committed
            && self.plan.operation != Operation::Rename
            && source.entry.may_recurse()
            && previous.entry.may_recurse()
        {
            return Ok(Some((target.clone(), Some(previous))));
        }
        self.choose_destination(source, target, previous, committed)
            .await
    }

    async fn choose_destination(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Item,
        committed: bool,
    ) -> Result<Option<(OperationPath, Option<Item>)>> {
        let age = modified_order(&source.entry, &previous.entry);
        let decision = if committed {
            protected_conflict(self.notify, &source.entry, &previous.entry)
        } else {
            conflict_decision(
                &mut self.policies,
                self.notify,
                &source.entry,
                &previous.entry,
                age.is_some(),
            )
        };
        self.check_cancel()?;
        match decision {
            Decision::Newer if age != Some(Age::Greater) => Ok(None),
            Decision::Replace | Decision::Newer => Ok(Some((target.clone(), Some(previous)))),
            Decision::KeepBoth => Ok(Some((self.keep_both(target).await?, None))),
            Decision::Cancel => {
                self.cancel.store(true, Ordering::Relaxed);
                self.check_cancel()?;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    async fn keep_both(&mut self, target: &OperationPath) -> Result<OperationPath> {
        let candidate = match target {
            OperationPath::Local(path) => OperationPath::Local(keep_both(path)?),
            OperationPath::Sftp(path) => self.keep_both_remote(path).await?,
        };
        if !matches!(
            (self.notify)(Event::ReserveDestination(candidate.clone())),
            Decision::Replace
        ) {
            return Err(safety::changed(
                "Keep-both destination claimed by another job",
            ));
        }
        Ok(candidate)
    }

    async fn keep_both_remote(&mut self, path: &SftpPath) -> Result<OperationPath> {
        let parent = path
            .parent()
            .ok_or_else(|| invalid("Missing destination directory"))?;
        for number in 1..=10_000 {
            self.check_cancel()?;
            let mut name = path.filename().to_vec();
            name.extend_from_slice(format!(" (copy {number})").as_bytes());
            let candidate = OperationPath::Sftp(parent.child(&name)?);
            if self.inspect(&candidate).await?.is_none() {
                return Ok(candidate);
            }
        }
        Err(invalid("Keep-both namespace exhausted").into())
    }
}

fn protected_conflict(
    notify: &mut dyn FnMut(Event) -> Decision,
    source: &Entry,
    previous: &Entry,
) -> Decision {
    let decision = notify(Event::Conflict {
        source: Box::new(source.clone()),
        destination: Box::new(previous.clone()),
        replace_available: false,
        newer_available: false,
    });
    match decision {
        Decision::KeepBoth | Decision::Cancel => decision,
        _ => Decision::Skip,
    }
}

fn can_review_conflict(
    previous: Option<&Item>,
    result: &EntryResult,
    attempt: &Result<()>,
) -> bool {
    previous.is_none()
        && !result.created_directory
        && result.recovery.is_none()
        && attempt
            .as_ref()
            .is_err_and(|error| error.outcome == Outcome::Changed)
}

fn modified_order(source: &Entry, target: &Entry) -> Option<Age> {
    fn sftp_seconds(time: Option<SystemTime>) -> Option<u32> {
        time?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_secs()
            .try_into()
            .ok()
    }
    if source.kind != target.kind {
        return None;
    }
    Some(sftp_seconds(source.modified)?.cmp(&sftp_seconds(target.modified)?))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(modified_order(&native, &remote), Some(Age::Equal));
        native.modified = Some(epoch + Duration::from_secs(43));
        assert_eq!(modified_order(&native, &remote), Some(Age::Greater));
        native.modified = Some(epoch - Duration::from_secs(1));
        assert_eq!(modified_order(&native, &remote), None);
    }
}
