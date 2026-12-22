//! Execution branches that stay on the original authenticated SFTP endpoint.
use super::*;

pub(super) fn require_distinct(source: &OperationPath, target: &OperationPath) -> Result<()> {
    if let (OperationPath::Sftp(source), OperationPath::Sftp(target)) = (source, target)
        && source.overlaps(target)
    {
        return Err(invalid("SFTP source and destination overlap").into());
    }
    Ok(())
}

impl<T: TransferTransport> Worker<'_, T> {
    fn route(&self) -> SftpRoute {
        self.plan.sftp.as_ref().expect("approved SFTP route").route
    }

    pub(super) fn native_rename(&self, source: &Item, previous: Option<&Item>) -> Result<bool> {
        if self.plan.operation == Operation::Rename {
            return standalone_rename(source, previous);
        }
        if self.route() != SftpRoute::SameEndpoint || self.plan.operation != Operation::Move {
            return Ok(false);
        }
        if self.options.checksum {
            return Err(
                invalid("Independent SHA-256 requires the approved client-streamed move").into(),
            );
        }
        if source.entry.may_recurse() && previous.is_some_and(|item| item.entry.may_recurse()) {
            return Ok(false);
        }
        if previous.is_some_and(|item| source.entry.may_recurse() || item.entry.may_recurse()) {
            return Err(invalid(
                "File/directory replacement unsupported; choose Keep both or Skip",
            )
            .into());
        }
        Ok(true)
    }

    pub(super) async fn rename_remote(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        previous: Option<&Item>,
        case_only: bool,
        result: &mut EntryResult,
    ) -> Result<()> {
        let (OperationPath::Sftp(from), OperationPath::Sftp(to)) = (&source.path, destination)
        else {
            return Err(invalid("Native SFTP rename requires two remote paths").into());
        };
        self.check_cancel()?;
        let expected = source.attributes.as_ref().expect("remote source");
        let mutation = cancellable(self.cancel, async |cancelled| {
            if case_only {
                self.endpoints
                    .source
                    .rename_case(from, expected, source.link_target.as_ref(), to, cancelled)
                    .await
            } else {
                self.endpoints
                    .source
                    .rename(
                        from,
                        expected,
                        source.link_target.as_ref(),
                        to,
                        previous.and_then(|item| item.attributes.as_ref()),
                        cancelled,
                    )
                    .await
            }
        })
        .await;
        mutation.map_err(|error| {
            self.mutation_failure(error, SftpRecoveryPhase::NativeRename, None, result)
        })?;
        self.progress(source, destination, Stage::Committed, 0);
        self.verify_rename(source, destination, case_only, result)
            .await?;
        result.destination_committed = true;
        result.created_directory = source.entry.may_recurse() && previous.is_none() && !case_only;
        Ok(())
    }

    pub(super) async fn rename_case(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        let (OperationPath::Sftp(from), OperationPath::Sftp(to)) = (&source.path, destination)
        else {
            return Err(invalid("SFTP case rename requires two remote paths").into());
        };
        let parent = from
            .parent()
            .filter(|parent| Some(parent) == to.parent().as_ref())
            .ok_or_else(|| invalid("SFTP case rename requires an unchanged parent directory"))?;
        result.destination = Some(destination.clone());
        let names = self
            .listed_as(&OperationPath::Sftp(parent), from.filename(), to.filename())
            .await?;
        if names != (true, false) {
            return Err(safety::changed(
                "The source spelling could not be confirmed for case rename",
            ));
        }
        self.rename_remote(source, destination, None, true, result)
            .await
    }

    async fn verify_rename(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        case_only: bool,
        result: &mut EntryResult,
    ) -> Result<()> {
        let mut expected = source.clone();
        expected.path = destination.clone();
        if let Err(error) = self.validate(&expected, true).await {
            return Err(uncertain_rename(result, &error.detail));
        }
        if case_only {
            let (OperationPath::Sftp(from), OperationPath::Sftp(to)) = (&source.path, destination)
            else {
                unreachable!("case-only SFTP rename");
            };
            let dir = OperationPath::Sftp(to.parent().expect("case rename parent"));
            return match self.listed_as(&dir, from.filename(), to.filename()).await {
                Ok((false, true)) => Ok(()),
                _ => Err(uncertain_rename(
                    result,
                    "The requested directory entry spelling could not be verified",
                )),
            };
        }
        match self.inspect(&source.path).await {
            Ok(None) => Ok(()),
            Ok(Some(_)) => {
                result.outcome = Outcome::CopiedSourceRetained;
                result.detail = "SFTP rename acknowledged but source path is still present".into();
                Ok(())
            }
            Err(error) => Err(uncertain_rename(result, &error.detail)),
        }
    }

    pub(super) async fn copy_remote(
        &mut self,
        source: &Item,
        destination: &SftpPath,
        previous: Option<&Item>,
        result: &mut EntryResult,
    ) -> Result<Item> {
        let streamed = match self.route() {
            SftpRoute::SameEndpoint => false,
            SftpRoute::SameEndpointStream | SftpRoute::Relay => true,
            _ => return Err(invalid("Same-endpoint SFTP route was not approved").into()),
        };
        let uploaded = T::copy_remote(
            self,
            source,
            destination,
            previous.and_then(|item| item.attributes.as_ref()),
            streamed,
            result,
        )
        .await?;
        let mut item = Item::remote(destination, uploaded.attributes);
        item.link_target = uploaded.link_target;
        Ok(item)
    }
}

fn standalone_rename(source: &Item, previous: Option<&Item>) -> Result<bool> {
    if previous.is_some_and(|item| source.entry.may_recurse() || item.entry.may_recurse()) {
        return Err(invalid("SFTP rename cannot replace a directory").into());
    }
    Ok(true)
}

fn uncertain_rename(result: &mut EntryResult, detail: &str) -> Failure {
    result.recovery = Some(Recovery::Sftp(Box::new(SftpRecovery {
        receipt: Default::default(),
        stage: None,
        phase: SftpRecoveryPhase::NativeRename,
        last_acknowledged: Some(SftpRecoveryPhase::NativeRename),
        writer: SftpWriterState::Absent,
        acknowledged_bytes: 0,
    })));
    Failure {
        outcome: Outcome::OutcomeUnknown,
        detail: format!("SFTP rename acknowledged but its result could not be verified. {detail}"),
    }
}
