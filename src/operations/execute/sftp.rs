use super::{compatible_replacement, conflict_decision, keep_both};
use crate::{
    fs::{
        Entry, EntryKind,
        remote::{same_named_entry, same_named_permissions},
    },
    operations::{
        Decision, EntryResult, Event, Operation, OperationPath, Options, Outcome, Plan, Record,
        Recovery, SftpPath, SftpRecovery, SftpRecoveryPhase, SftpRoute, Stage, backend,
        mounts::Mounts,
        plan::invalid,
        queue,
        safety::{self, Failure, Parents, Result},
    },
    ssh::{MkdirFailure, Session, SftpMutation, SftpReceipt, SftpRequest, SftpWriterState},
    workers::Connection,
};
use russh_sftp::protocol::{FileAttributes, FileType, SftpString};
use std::{
    collections::HashSet,
    fs,
    future::Future,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::oneshot;

pub(in crate::operations) mod aliases;
mod conflicts;
mod directories;
mod evidence;
mod payload;
mod recovery;
mod same_endpoint;
mod standalone;
mod transport;
mod trash;
use conflicts::AttemptFailure;
use transport::{Endpoints, TransferTransport};

#[cfg(test)]
mod tests;
#[cfg(all(test, windows))]
pub(crate) use tests::native_compressed_upload;
#[cfg(test)]
pub(crate) use tests::{native_case_only_rename, native_recursive_collision};

pub(in crate::operations) async fn execute(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    leases: &[Arc<Connection>],
    notify: impl FnMut(Event) -> Decision,
) -> Record {
    let sftp = plan.sftp.as_ref().expect("approved SFTP plan");
    let root = match sftp.route {
        SftpRoute::Download
        | SftpRoute::SameEndpoint
        | SftpRoute::SameEndpointStream
        | SftpRoute::Relay
        | SftpRoute::Standalone => sftp.source.as_ref(),
        SftpRoute::Upload => sftp.destination.as_ref(),
    };
    let Some(connection) =
        root.and_then(|root| leases.iter().find(|lease| root.matches_connection(lease)))
    else {
        return queue::unsuccessful(
            plan,
            Outcome::Failed,
            "Approved SFTP route or connection unavailable",
        );
    };
    let session: &Session = connection;
    if sftp.route == SftpRoute::Relay {
        let destination = sftp
            .destination
            .as_ref()
            .and_then(|path| leases.iter().find(|lease| path.matches_connection(lease)));
        let Some(destination) = destination.filter(|other| !Arc::ptr_eq(connection, other)) else {
            return queue::unsuccessful(
                plan,
                Outcome::Failed,
                "Approved SFTP relay destination unavailable",
            );
        };
        return execute_with_pair(
            plan,
            options,
            cancel,
            session,
            Some(&***destination),
            notify,
        )
        .await;
    }
    execute_with_transport(plan, options, cancel, session, notify).await
}

async fn execute_with_transport(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    session: &impl TransferTransport,
    notify: impl FnMut(Event) -> Decision,
) -> Record {
    execute_with_pair(plan, options, cancel, session, None, notify).await
}

async fn execute_with_pair<T: TransferTransport>(
    plan: &Plan,
    options: Options,
    cancel: &AtomicBool,
    session: &T,
    destination_session: Option<&T>,
    mut notify: impl FnMut(Event) -> Decision,
) -> Record {
    if let Err(error) = plan.validate_directories() {
        return queue::unsuccessful(plan, error.outcome, &error.detail);
    }
    let mount_operation = if plan
        .sftp
        .as_ref()
        .is_some_and(|route| route.source.is_some())
    {
        Operation::Copy
    } else {
        plan.operation
    };
    let mounts = match Mounts::capture(mount_operation) {
        Ok(mounts) => mounts,
        Err(error) => return queue::unsuccessful(plan, Outcome::Failed, &error.to_string()),
    };
    let _transfer = session.prioritize_transfer();
    let _destination_transfer =
        destination_session.and_then(TransferTransport::prioritize_transfer);
    let mut worker = Worker {
        endpoints: Endpoints::new(session, destination_session, plan),
        options,
        cancel,
        notify: &mut notify,
        plan,
        mounts,
        policies: Vec::new(),
        stages: Default::default(),
        committed_destinations: plan.committed_destinations.iter().cloned().collect(),
        record: Record::default(),
        halted: false,
    };
    if let Err(error) = worker.preflight().await {
        return queue::unsuccessful(plan, error.outcome, &error.detail);
    }
    worker.run().await;
    worker.record
}

struct Worker<'a, T = Session> {
    endpoints: Endpoints<'a, T>,
    options: Options,
    cancel: &'a AtomicBool,
    notify: &'a mut dyn FnMut(Event) -> Decision,
    plan: &'a Plan,
    mounts: Mounts,
    stages: payload::upload::StageBatch,
    policies: Vec<((EntryKind, EntryKind), Decision)>,
    committed_destinations: aliases::Publications,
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

struct DirectoryStart {
    target: Item,
    local: Option<Parents>,
    depth: usize,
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
    async fn preflight(&mut self) -> Result<()> {
        if self.plan.operation == Operation::Delete {
            self.validate_deletion().await?;
        }
        self.check_selected_directory_overlap().await?;
        self.check_retry_sources().await
    }

    async fn run(&mut self) {
        if self.plan.operation.creates_entry() {
            self.create_entry().await;
            return;
        }
        for (index, operand) in self.plan.operands.iter().enumerate() {
            self.stages.remaining = self.plan.operands.len() - index;
            let Ok(path) = self.plan.operation_source(operand) else {
                continue;
            };
            let mut result = EntryResult::new(path.clone(), operand.kind);
            let outcome = match self.unstarted() {
                Some(failure) => Err(failure),
                None if self
                    .plan
                    .sftp
                    .as_ref()
                    .is_some_and(|route| route.route == SftpRoute::Standalone) =>
                {
                    self.mutate_operand(operand, &path, &mut result).await
                }
                None => self.transfer_root(operand, &path, &mut result).await,
            };
            result.finish(outcome);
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
        let proposed = self.plan.operation_target(approved);
        if let Ok(destination) = &proposed {
            result.destination = destination.clone();
        }
        let source = self.inspect_source(path).await?;
        let contents = !self.plan.retrying || !approved.may_recurse();
        if path.as_local().is_some() {
            safety::revalidate(approved, contents)?;
        } else if approved.approval_key(contents) != source.entry.approval_key(contents) {
            return Err(safety::changed("Remote source changed since approval"));
        }
        let Some(destination) = self.root_destination(&source.entry, proposed).await? else {
            result.outcome = Outcome::Skipped;
            return Ok(());
        };
        result.destination = Some(destination.clone());
        self.transfer(&source, &destination, 0, result).await
    }

    async fn root_destination(
        &mut self,
        source: &Entry,
        proposed: io::Result<Option<OperationPath>>,
    ) -> Result<Option<OperationPath>> {
        match proposed {
            Ok(Some(destination)) => Ok(Some(destination)),
            Ok(None) => Err(invalid("Transfer destination missing").into()),
            Err(error) => match &self.plan.sftp {
                Some(plan) if plan.route == SftpRoute::Download => {
                    if let Some(parent) = self.plan.destination.as_deref() {
                        self.review_destination_name(
                            source,
                            &OperationPath::Local(parent.into()),
                            error,
                        )
                        .await
                    } else {
                        Err(error.into())
                    }
                }
                _ => Err(error.into()),
            },
        }
    }

    async fn transfer(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<()> {
        let directory = self
            .transfer_step(source, destination, depth, result)
            .await?;
        if let Some(start) = directory {
            self.directory(source, start, result).await?;
        }
        Ok(())
    }

    async fn transfer_step(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        depth: usize,
        result: &mut EntryResult,
    ) -> Result<Option<DirectoryStart>> {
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
        let Some(destination) = self.qualify_destination(&source.entry, destination).await? else {
            result.outcome = Outcome::Skipped;
            return Ok(None);
        };
        self.attempt_step(source, &destination, depth, result).await
    }

    async fn transfer_resolved(
        &mut self,
        source: &Item,
        resolved: &conflicts::ResolvedDestination,
        depth: usize,
        result: &mut EntryResult,
    ) -> std::result::Result<Option<DirectoryStart>, AttemptFailure> {
        let conflicts::ResolvedDestination {
            target,
            previous,
            qualified,
        } = resolved;
        let previous = previous.as_ref();
        result.destination = Some(target.clone());
        if !qualified
            && self
                .qualify_resolved(source, target, previous, depth)
                .await?
        {
            return Err(safety::changed(
                "The destination may be an earlier publication by this job",
            )
            .into());
        }
        if self.native_rename(source, previous)? {
            self.rename_remote(source, target, previous, false, result)
                .await?;
            return Ok(None);
        }
        if source.entry.may_recurse() {
            return self
                .prepare_directory(source, target, previous, depth, result)
                .await
                .map(Some);
        }
        self.leaf(source, target, previous, result).await?;
        Ok(None)
    }

    async fn leaf(
        &mut self,
        source: &Item,
        destination: &OperationPath,
        previous: Option<&Item>,
        result: &mut EntryResult,
    ) -> Result<()> {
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
                    (
                        source.attributes.as_ref().expect("remote source"),
                        source.link_target.as_ref(),
                    ),
                    target,
                    previous.map(|item| &item.entry),
                    result,
                )
                .await?;
                Item::local(target, entry)
            }
            (OperationPath::Sftp(_), OperationPath::Sftp(path)) => {
                self.copy_remote(source, path, previous, result).await?
            }
            _ => return Err(invalid("Transfer requires one local and one SSH endpoint").into()),
        };
        result.destination_committed = true;
        self.remove_after_commit(source, &committed, &local, result)
            .await
    }

    fn progress(&mut self, source: &Item, destination: &OperationPath, stage: Stage, bytes: u64) {
        (self.notify)(Event::Progress {
            source: source.path.clone().into(),
            destination: destination.clone().into(),
            stage,
            bytes,
            estimate: None,
        });
    }

    fn push_result(&mut self, result: EntryResult) {
        self.halted |= result.outcome == Outcome::OutcomeUnknown;
        if result.destination_committed
            && let Some(destination) = &result.destination
        {
            self.committed_destinations.insert(destination.clone());
        }
        self.record.entries.push(result);
    }

    fn stopped(&self) -> bool {
        self.halted
            || self.endpoints.source.is_closed()
            || self
                .endpoints
                .destination
                .is_some_and(|(session, _)| session.is_closed())
            || self.cancel.load(Ordering::Relaxed)
    }

    fn check_cancel(&self) -> Result<()> {
        crate::fs::check_cancelled(self.cancel).map_err(Into::into)
    }

    fn remote_error(&mut self, error: io::Error) -> Failure {
        self.halted |= connection_failed(&error);
        error.into()
    }
}

pub(in crate::operations) fn connection_failed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::TimedOut
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected
    )
}

fn native_parents(source: &OperationPath, destination: &OperationPath) -> Result<Option<Parents>> {
    source
        .as_local()
        .or_else(|| destination.as_local())
        .map(Parents::capture)
        .transpose()
}

pub(in crate::operations) async fn cancellable<T, F: Future<Output = T>>(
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
