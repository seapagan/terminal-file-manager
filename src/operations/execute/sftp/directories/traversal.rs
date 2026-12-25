use super::*;
use crate::operations::execute::directory::require_complete_children;

enum PendingChild {
    Local(std::path::PathBuf),
    Remote(Box<(Entry, FileAttributes)>),
}

enum DirectoryChildren {
    Local(Box<fs::ReadDir>),
    Remote(std::vec::IntoIter<(Entry, FileAttributes)>),
    Empty,
}

impl DirectoryChildren {
    fn next(&mut self) -> Option<io::Result<PendingChild>> {
        match self {
            Self::Local(entries) => entries
                .next()
                .map(|entry| entry.map(|entry| PendingChild::Local(entry.path()))),
            Self::Remote(entries) => entries
                .next()
                .map(|pair| Ok(PendingChild::Remote(Box::new(pair)))),
            Self::Empty => None,
        }
    }
}

struct DirectoryFrame {
    source: Item,
    target: Item,
    local: Option<Parents>,
    children: DirectoryChildren,
    result: EntryResult,
    complete: bool,
    finalize: bool,
    depth: usize,
    failure: Option<Failure>,
}

impl<T: TransferTransport> Worker<'_, T> {
    pub(in crate::operations::execute::sftp) async fn directory(
        &mut self,
        source: &Item,
        start: DirectoryStart,
        result: &mut EntryResult,
    ) -> Result<()> {
        let mut frames = vec![self.start_directory(source.clone(), start, result).await?];
        while !frames.is_empty() {
            if self.stopped() {
                frames.last_mut().expect("active directory").children = DirectoryChildren::Empty;
            }
            let child = frames.last_mut().expect("active directory").children.next();
            if let Some(child) = child {
                let next = self
                    .process_child(frames.last_mut().expect("active directory"), child)
                    .await;
                match next {
                    Ok(Some((source, start, mut child_result))) => {
                        match self.start_directory(source, start, &mut child_result).await {
                            Ok(child_frame) => frames.push(child_frame),
                            Err(error) => {
                                child_result.finish(Err(error));
                                self.push_result(child_result);
                                frames.last_mut().expect("parent directory").complete = false;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let frame = frames.last_mut().expect("active directory");
                        frame.children = DirectoryChildren::Empty;
                        frame.complete = false;
                        frame.failure = Some(error);
                    }
                }
                continue;
            }
            let mut frame = frames.pop().expect("active directory");
            let outcome = self.finish_frame(&mut frame).await;
            if let Some(parent) = frames.last_mut() {
                let complete = frame.result.finish(outcome);
                self.push_result(frame.result);
                parent.complete &= complete;
            } else {
                *result = frame.result;
                return outcome;
            }
        }
        unreachable!("root directory frame")
    }

    async fn start_directory(
        &mut self,
        source: Item,
        start: DirectoryStart,
        result: &mut EntryResult,
    ) -> Result<DirectoryFrame> {
        let local = native_parents(&source.path, &start.target)?;
        let target = match self
            .create_or_merge_directory(&start.target, start.previous.as_ref(), result)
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
        let retained = self.plan.retained_directory(&source.path, &start.target);
        result.destination_committed |=
            retained.is_some() && self.plan.committed_destinations.contains(&start.target);
        let finalize =
            result.created_directory || retained.is_some_and(|directory| directory.finalize);
        let (children, failure) = self.list_children(&source).await;
        Ok(DirectoryFrame {
            source,
            target,
            local,
            children,
            result: result.clone(),
            complete: true,
            finalize,
            depth: start.depth,
            failure,
        })
    }

    async fn list_children(&mut self, source: &Item) -> (DirectoryChildren, Option<Failure>) {
        let listed = match &source.path {
            OperationPath::Local(path) => fs::read_dir(path)
                .map(Box::new)
                .map(DirectoryChildren::Local),
            OperationPath::Sftp(path) => cancellable(self.cancel, |cancelled| {
                self.endpoints
                    .for_path(path)
                    .list(path.as_bytes(), cancelled)
            })
            .await
            .map(|items| DirectoryChildren::Remote(items.collect::<Vec<_>>().into_iter())),
        };
        let (children, failure) = match listed {
            Ok(children) => (children, None),
            Err(error) => {
                let failure = if matches!(source.path, OperationPath::Sftp(_)) {
                    self.remote_error(error)
                } else {
                    error.into()
                };
                (DirectoryChildren::Empty, Some(failure))
            }
        };
        (children, failure)
    }

    async fn finish_frame(&mut self, frame: &mut DirectoryFrame) -> Result<()> {
        let transfer = if let Some(error) = frame.failure.take() {
            Err(error)
        } else {
            self.complete_directory(frame).await
        };
        if transfer.is_err() || !frame.result.outcome.successful() {
            let observed = self.directory_checkpoint(&frame.target).await;
            frame.result.retry_directory = Some(Box::new(crate::operations::RetryDirectory {
                observed,
                finalize: frame.finalize,
            }));
        }
        transfer
    }

    async fn complete_directory(&mut self, frame: &mut DirectoryFrame) -> Result<()> {
        require_complete_children(frame.complete && !self.stopped())?;
        if frame.finalize {
            self.finish_directory(
                &frame.source,
                &mut frame.target,
                frame.local.as_ref(),
                &mut frame.result,
            )
            .await?;
            frame.finalize = false;
        }
        self.remove_after_commit(
            &frame.source,
            &frame.target,
            &frame.local,
            &mut frame.result,
        )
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
            Some(target) => Ok(target.clone()),
            None => self.create_directory(destination, result).await,
        }
    }

    fn child_destination(
        &mut self,
        frame: &DirectoryFrame,
        child: &Item,
    ) -> Result<Option<OperationPath>> {
        let destination = if let Some(retained) = self.plan.retry_targets.get(&child.path) {
            Ok(retained.path.clone())
        } else {
            child_destination(&frame.target, child)
        };
        match (destination, &frame.target.path) {
            (Err(error), OperationPath::Local(parent)) => self.review_destination_name(
                &child.entry,
                &OperationPath::Local(parent.clone()),
                error,
            ),
            (candidate, _) => candidate.map(Some).map_err(Into::into),
        }
    }

    async fn next_item(
        &mut self,
        frame: &mut DirectoryFrame,
        next: PendingChild,
    ) -> Result<Option<Item>> {
        match next {
            PendingChild::Local(path) => {
                if self
                    .plan
                    .already_transferred(&OperationPath::Local(path.clone()))
                {
                    return Ok(None);
                }
                Ok(Some(Item::local(&path, crate::fs::inspect(&path))))
            }
            PendingChild::Remote(pair) => {
                let (entry, attributes) = *pair;
                let OperationPath::Sftp(parent) = &frame.source.path else {
                    unreachable!("remote child of local source")
                };
                let raw = entry.remote.as_ref().expect("remote listing");
                if matches!(raw.name.as_bytes(), b"." | b"..") {
                    return Ok(None);
                }
                let path = parent.listed_child(raw)?;
                let exact = OperationPath::Sftp(path.clone());
                if self.plan.already_transferred(&exact) {
                    return Ok(None);
                }
                match self.listed_source(&path, &entry, attributes).await {
                    Ok(item) => Ok(Some(item)),
                    Err(error) => {
                        let mut result = EntryResult::new(exact, entry.kind);
                        result.finish(Err(error));
                        self.push_result(result);
                        frame.complete = false;
                        Ok(None)
                    }
                }
            }
        }
    }

    async fn process_child(
        &mut self,
        frame: &mut DirectoryFrame,
        next: io::Result<PendingChild>,
    ) -> Result<Option<(Item, DirectoryStart, EntryResult)>> {
        let Some(child) = self.next_item(frame, next?).await? else {
            return Ok(None);
        };
        self.validate_child_parent(frame).await?;
        let destination = self.child_destination(frame, &child);
        match destination {
            Ok(None) => {
                let mut result = EntryResult::new(child.path, child.entry.kind);
                result.outcome = Outcome::Skipped;
                self.push_result(result);
                frame.complete = false;
                Ok(None)
            }
            Ok(Some(destination)) => {
                let mut result = EntryResult::new(child.path.clone(), child.entry.kind);
                result.destination = Some(destination.clone());
                let transfer = self
                    .transfer_step(&child, &destination, frame.depth + 1, &mut result)
                    .await;
                match transfer {
                    Ok(Some(start)) => Ok(Some((child, start, result))),
                    outcome => {
                        let complete = result.finish(outcome.map(|_| ()));
                        self.push_result(result);
                        frame.complete &= complete;
                        Ok(None)
                    }
                }
            }
            Err(error) => {
                let mut result = EntryResult::new(child.path, child.entry.kind);
                result.finish(Err(error));
                self.push_result(result);
                frame.complete = false;
                Ok(None)
            }
        }
    }

    async fn validate_child_parent(&mut self, frame: &DirectoryFrame) -> Result<()> {
        self.check_cancel()?;
        if self.plan.sftp.as_ref().map(|plan| plan.route) != Some(SftpRoute::Download) {
            self.validate(&frame.source, false).await?;
        }
        self.validate(&frame.target, false).await
    }
}
