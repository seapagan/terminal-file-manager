use super::{conflict_decision, keep_both};
use crate::{
    fs::{Entry, EntryKind},
    operations::{
        Decision, EntryResult, Event, Operation, OperationPath, Options, Outcome, Plan, Record,
        Recovery, SftpPath, SftpRecovery, SftpRecoveryPhase, SftpRoute, Stage, backend,
        mounts::Mounts,
        plan::invalid,
        queue,
        safety::{self, Failure, Parents, Result},
    },
    ssh::{Session, SftpMutation, SftpWriterState},
    workers::Connection,
};
use russh_sftp::protocol::{FileAttributes, FileType, SftpString};
use std::{
    fs,
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;

mod conflicts;
mod directories;
mod payload;
mod recovery;
mod transport;
use transport::TransferTransport;

#[cfg(test)]
mod tests;

pub(in crate::operations) async fn execute(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    leases: &[Arc<Connection>],
    notify: impl FnMut(Event) -> Decision,
) -> Record {
    let sftp = plan.sftp.as_ref().expect("approved SFTP plan");
    let root = match sftp.route {
        SftpRoute::Download => sftp.source.as_ref(),
        SftpRoute::Upload => sftp.destination.as_ref(),
        _ => None,
    };
    let Some(connection) =
        root.and_then(|root| leases.iter().find(|lease| root.matches_connection(lease)))
    else {
        return queue::unsuccessful(
            plan,
            Outcome::Failed,
            "Approved Local ↔ SSH route or connection unavailable",
        );
    };
    let session: &Session = connection;
    execute_with_transport(plan, options, cancel, session, notify).await
}

async fn execute_with_transport(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    session: &impl TransferTransport,
    mut notify: impl FnMut(Event) -> Decision,
) -> Record {
    if let Err(error) = plan.validate_directories() {
        return queue::unsuccessful(plan, error.outcome, &error.detail);
    }
    let mounts = match Mounts::capture(plan.operation) {
        Ok(mounts) => mounts,
        Err(error) => return queue::unsuccessful(plan, Outcome::Failed, &error.to_string()),
    };
    let mut worker = Worker {
        session,
        options,
        cancel,
        notify: &mut notify,
        plan,
        mounts,
        policies: Vec::new(),
        record: Record::default(),
        halted: false,
    };
    worker.run().await;
    worker.record
}

struct Worker<'a, T = Session> {
    session: &'a T,
    options: Options,
    cancel: &'a AtomicBool,
    notify: &'a mut dyn FnMut(Event) -> Decision,
    plan: &'a Plan,
    mounts: Mounts,
    policies: Vec<((EntryKind, EntryKind), Decision)>,
    record: Record,
    halted: bool,
}

#[derive(Clone)]
struct Item {
    path: OperationPath,
    entry: Entry,
    attributes: Option<FileAttributes>,
    link_target: Option<SftpString>,
}

impl Item {
    fn remote(path: &SftpPath, attrs: FileAttributes) -> Self {
        Self {
            path: OperationPath::Sftp(path.clone()),
            entry: Entry::from_sftp_metadata(
                SftpString::from(path.as_bytes()),
                SftpString::from(path.filename()),
                attrs.clone(),
                0,
            ),
            attributes: Some(attrs),
            link_target: None,
        }
    }

    fn local(path: &std::path::Path, entry: Entry) -> Self {
        Self {
            path: OperationPath::Local(path.to_owned()),
            entry,
            attributes: None,
            link_target: None,
        }
    }
}

impl<T: TransferTransport> Worker<'_, T> {
    async fn run(&mut self) {
        for operand in &self.plan.operands {
            let Ok(path) = self.plan.operation_source(operand) else {
                continue;
            };
            if self.plan.already_transferred(&path) {
                continue;
            }
            let mut result = entry_result(path.clone(), operand.kind);
            let outcome = match self.unstarted() {
                Some(failure) => Err(failure),
                None => self.transfer_root(operand, &path, &mut result).await,
            };
            finish_result(&mut result, outcome);
            self.push_result(result);
        }
        if self.record.entries.is_empty() && self.cancel.load(Ordering::Relaxed) {
            self.record = queue::unsuccessful(
                self.plan,
                Outcome::Cancelled,
                "Transfer cancelled before execution",
            );
        }
    }

    fn unstarted(&self) -> Option<Failure> {
        if self.cancel.load(Ordering::Relaxed) {
            return Some(io::Error::new(io::ErrorKind::Interrupted, "Transfer cancelled").into());
        }
        self.stopped().then(|| {
            io::Error::other("Remaining entries paused after an SSH failure or unresolved mutation")
                .into()
        })
    }

    async fn transfer_root(
        &mut self,
        approved: &Entry,
        path: &OperationPath,
        result: &mut EntryResult,
    ) -> Result<()> {
        let destination = self
            .plan
            .operation_target(approved)?
            .ok_or_else(|| invalid("Transfer destination missing"))?;
        result.destination = Some(destination.clone());
        self.check_parents(path).await?;
        let source = self.inspect_source(path).await?;
        if path.as_local().is_some() {
            safety::revalidate(approved, !self.plan.retrying || !approved.may_recurse())?;
        } else if !same_listing(approved, &source.entry, self.plan.retrying) {
            return Err(safety::changed("Remote source changed since approval"));
        }
        self.transfer(&source, &destination, 0, result).await
    }

    fn entry<'a>(
        &'a mut self,
        source: &'a Item,
        destination: &'a OperationPath,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = bool> + 'a>> {
        Box::pin(async move {
            if self.plan.already_transferred(&source.path) {
                return true;
            }
            let mut result = entry_result(source.path.clone(), source.entry.kind);
            result.destination = Some(destination.clone());
            let outcome = self.transfer(source, destination, depth, &mut result).await;
            finish_result(&mut result, outcome);
            let complete = result.outcome == Outcome::Completed;
            self.push_result(result);
            complete
        })
    }

    async fn transfer(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        self.check_cancel()?;
        if depth > 128 {
            return Err(invalid("Maximum recursion depth reached").into());
        }
        if !matches!(
            source.entry.kind,
            EntryKind::File | EntryKind::Link | EntryKind::Directory
        ) {
            return Err(invalid("Unsupported special/reparse entry; no stream opened").into());
        }
        if source.path.as_local().is_some() {
            self.mounts.reject(&source.entry)?;
        }
        self.attempt(source, destination, depth, result).await
    }

    async fn attempt(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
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

    async fn transfer_resolved(
        &mut self,
        source: &Item,
        target: OperationPath,
        previous: Option<&Item>,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        result.destination = Some(target.clone());
        self.check_parents(&source.path).await?;
        self.validate(source, true).await?;
        self.check_parents(&target).await?;
        if source.entry.may_recurse() {
            return self
                .directory(source, &target, previous, depth, result)
                .await;
        }
        self.leaf(source, &target, previous, result).await
    }

    async fn leaf(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        previous: Option<&Item>,
        result: &mut EntryResult,
    ) -> Result<()> {
        if previous.is_some_and(|entry| entry.entry.may_recurse()) {
            return Err(
                invalid("Directory replacement unsupported; choose Keep both or Skip").into(),
            );
        }
        let local = native_parents(&source.path, destination)?;
        let committed = match (&source.path, destination) {
            (OperationPath::Local(_), OperationPath::Sftp(path)) => {
                let uploaded = T::upload(
                    self,
                    &source.entry,
                    path,
                    previous.and_then(|item| item.attributes.as_ref()),
                    result,
                )
                .await?;
                let mut item = Item::remote(path, uploaded.attributes);
                item.link_target = uploaded.link_target;
                item
            }
            (OperationPath::Sftp(path), OperationPath::Local(target)) => {
                let entry = T::download(
                    self,
                    path,
                    source.attributes.as_ref().expect("remote source"),
                    target,
                    previous.map(|item| &item.entry),
                    result,
                )
                .await?;
                Item::local(target, entry)
            }
            _ => return Err(invalid("Transfer requires one local and one SSH endpoint").into()),
        };
        self.remove_after_commit(source, &committed, &local, result)
            .await
    }

    async fn inspect(&mut self, path: &OperationPath) -> Result<Option<Item>> {
        match path {
            OperationPath::Local(path) => {
                Ok(safety::existing(path)?.map(|entry| Item::local(path, entry)))
            }
            OperationPath::Sftp(path) => match self.session.stat(path.as_bytes()).await {
                Ok(attrs) => Ok(Some(Item::remote(path, attrs))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(self.remote_error(error)),
            },
        }
    }

    async fn inspect_source(&mut self, path: &OperationPath) -> Result<Item> {
        let mut item = self
            .inspect(path)
            .await?
            .ok_or_else(|| safety::changed("Approved source is missing"))?;
        if let OperationPath::Sftp(path) = path
            && item.entry.kind == EntryKind::Link
        {
            let target = self
                .session
                .read_link(path.as_bytes())
                .await
                .map_err(|error| self.remote_error(error))?;
            item.link_target = Some(target);
        }
        Ok(item)
    }

    async fn validate(&mut self, item: &Item, contents: bool) -> Result<()> {
        match &item.path {
            OperationPath::Local(_) => safety::revalidate(&item.entry, contents),
            OperationPath::Sftp(path) => {
                let current = self
                    .inspect(&item.path)
                    .await?
                    .ok_or_else(|| safety::changed("Remote entry disappeared"))?;
                if !same_remote(
                    item.attributes.as_ref().expect("remote entry"),
                    current.attributes.as_ref().expect("remote entry"),
                    contents,
                ) {
                    return Err(safety::changed("Remote entry changed"));
                }
                if let Some(expected) = &item.link_target {
                    let target = self
                        .session
                        .read_link(path.as_bytes())
                        .await
                        .map_err(|error| self.remote_error(error))?;
                    if &target != expected {
                        return Err(safety::changed("Remote symlink target changed"));
                    }
                }
                Ok(())
            }
        }
    }

    async fn check_parents(&mut self, path: &OperationPath) -> Result<()> {
        match path {
            OperationPath::Local(path) => Parents::capture(path)?.validate(),
            OperationPath::Sftp(path) => {
                let mut parent = path.parent();
                while let Some(directory) = parent {
                    self.check_cancel()?;
                    let attrs = self
                        .session
                        .stat(directory.as_bytes())
                        .await
                        .map_err(|error| self.remote_error(error))?;
                    if attrs.file_type() != FileType::Dir {
                        return Err(safety::changed(
                            "Remote transfer ancestor is no longer a directory",
                        ));
                    }
                    parent = directory.parent();
                }
                Ok(())
            }
        }
    }

    fn progress(&mut self, source: &Item, destination: &OperationPath, stage: Stage, bytes: u64) {
        (self.notify)(Event::SftpProgress {
            source: source.path.clone(),
            destination: destination.clone(),
            stage,
            bytes,
        });
    }

    fn push_result(&mut self, result: EntryResult) {
        self.halted |= result.outcome == Outcome::OutcomeUnknown;
        self.record.entries.push(result);
    }

    fn stopped(&self) -> bool {
        self.halted || self.session.is_closed() || self.cancel.load(Ordering::Relaxed)
    }

    fn check_cancel(&self) -> Result<()> {
        crate::fs::check_cancelled(self.cancel).map_err(Into::into)
    }

    fn remote_error(&mut self, error: io::Error) -> Failure {
        if matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::TimedOut
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::NotConnected
        ) {
            self.halted = true;
        }
        error.into()
    }
}

fn native_parents(source: &OperationPath, destination: &OperationPath) -> Result<Parents> {
    Parents::capture(
        source
            .as_local()
            .or_else(|| destination.as_local())
            .ok_or_else(|| invalid("Missing native transfer path"))?,
    )
}

fn same_remote(previous: &FileAttributes, current: &FileAttributes, contents: bool) -> bool {
    previous.permissions == current.permissions
        && previous.uid == current.uid
        && previous.gid == current.gid
        && (!contents || (previous.size == current.size && previous.mtime == current.mtime))
}

fn same_listing(approved: &Entry, current: &Entry, retrying: bool) -> bool {
    approved.kind == current.kind
        && approved.mode == current.mode
        && ((retrying && approved.may_recurse())
            || (approved.size == current.size && approved.modified == current.modified))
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

fn entry_result(source: OperationPath, kind: EntryKind) -> EntryResult {
    EntryResult {
        source,
        kind,
        recovery: None,
        trash: None,
        destination: None,
        outcome: Outcome::Completed,
        bytes: 0,
        checksum_verified: false,
        created_directory: false,
        detail: String::new(),
    }
}

fn finish_result(result: &mut EntryResult, outcome: Result<()>) {
    if let Err(error) = outcome {
        result.outcome = error.outcome;
        result.detail = error.detail;
    }
}

async fn cancellable<T, F: Future<Output = T>>(
    cancel: &AtomicBool,
    start: impl FnOnce(Option<oneshot::Receiver<()>>) -> F,
) -> T {
    let (send, receive) = oneshot::channel();
    let request = start(Some(receive));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => result,
        () = async {
            while !cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        } => {
            let _ = send.send(());
            request.await
        }
    }
}
