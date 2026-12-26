use super::*;
use crate::operations::backend::SftpPlan;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
};

mod native;

#[derive(Default)]
pub(super) struct Remote {
    pub(super) win32: bool,
    pub(super) case_insensitive: bool,
    pub(super) aliases: BTreeMap<Vec<u8>, Vec<u8>>,
    pub(super) entries: RefCell<BTreeMap<Vec<u8>, FileAttributes>>,
    pub(super) payloads: RefCell<BTreeMap<Vec<u8>, Vec<u8>>>,
    pub(super) links: RefCell<BTreeMap<Vec<u8>, SftpString>>,
    pub(super) publications: RefCell<Vec<OperationPath>>,
    pub(super) removals: RefCell<Vec<Vec<u8>>>,
    pub(super) collide_once: Cell<bool>,
    pub(super) lose_remove_reply: Cell<bool>,
    pub(super) lose_mkdir_reply: Cell<bool>,
    pub(super) contend_at_mkdir: Cell<Option<&'static [u8]>>,
    pub(super) replace_created_dir: Cell<bool>,
    pub(super) lose_chmod_evidence: Cell<Option<SftpRequest>>,
    pub(super) cancel_at_remove: Option<Arc<AtomicBool>>,
    pub(super) renames: RefCell<Vec<(Vec<u8>, Vec<u8>)>>,
    pub(super) rename_fault: Cell<Option<RenameFault>>,
    pub(super) copy_routes: RefCell<Vec<bool>>,
    pub(super) copy_unsupported: Cell<bool>,
    pub(super) stat_faults: RefCell<BTreeMap<Vec<u8>, io::ErrorKind>>,
    pub(super) list_fault: Cell<Option<io::ErrorKind>>,
    pub(super) stat_barrier: RefCell<Option<(&'static [u8], Arc<tokio::sync::Barrier>)>>,
    pub(super) trash_failure: RefCell<Option<crate::ssh::SftpTrashFailure>>,
}

#[derive(Clone, Copy)]
pub(super) enum RenameFault {
    CrossDevice,
    LostReply,
    SameObject,
    LateCollision,
}

impl Remote {
    pub(super) fn put(&self, path: &[u8], attributes: FileAttributes) {
        self.entries.borrow_mut().insert(path.to_vec(), attributes);
    }

    pub(super) fn contains(&self, path: &[u8]) -> bool {
        self.entries.borrow().contains_key(path)
    }

    pub(super) fn directory(&self, path: &[u8]) {
        self.put(path, attributes(0o40755, 0));
    }
}

impl TransferTransport for Remote {
    fn is_closed(&self) -> bool {
        false
    }

    fn is_win32_openssh(&self) -> bool {
        self.win32
    }

    async fn stat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        let barrier = self.stat_barrier.borrow().clone();
        if let Some((expected, barrier)) = barrier
            && path == expected
        {
            barrier.wait().await;
            barrier.wait().await;
        }
        if let Some(kind) = self.stat_faults.borrow().get(path) {
            return Err((*kind).into());
        }
        let entries = self.entries.borrow();
        entries
            .get(self.aliases.get(path).map_or(path, Vec::as_slice))
            .or_else(|| {
                self.case_insensitive
                    .then(|| {
                        entries
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(path))
                            .map(|(_, attrs)| attrs)
                    })
                    .flatten()
            })
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    async fn read_link(&self, path: &[u8]) -> io::Result<SftpString> {
        Ok(self
            .links
            .borrow()
            .get(path)
            .expect("unexpected READLINK")
            .clone())
    }

    async fn list(
        &self,
        path: &[u8],
        _: Option<oneshot::Receiver<()>>,
    ) -> io::Result<impl Iterator<Item = (Entry, FileAttributes)> + use<>> {
        if let Some(kind) = self.list_fault.get() {
            return Err(kind.into());
        }
        let prefix = if path == b"/" {
            path.to_vec()
        } else {
            [path, b"/"].concat()
        };
        let mut entries = Vec::new();
        for (name, attrs) in self.entries.borrow().iter() {
            if let Some(child) = name.strip_prefix(prefix.as_slice())
                && !child.is_empty()
                && !child.contains(&b'/')
            {
                let entry = Entry::from_sftp_metadata(
                    name.as_slice().into(),
                    child.into(),
                    attrs.clone(),
                    0,
                );
                entries.push((entry, attrs.clone()));
            }
        }
        Ok(entries.into_iter())
    }

    async fn mkdir(
        &self,
        path: &[u8],
        mode: Option<u32>,
        _: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        if self.contend_at_mkdir.get() == Some(path) {
            self.contend_at_mkdir.set(None);
            self.put(path, attributes(0o100644, 8));
            self.payloads
                .borrow_mut()
                .insert(path.to_vec(), b"sentinel".to_vec());
            return Err(SftpMutation::Failed(io::ErrorKind::AlreadyExists.into()));
        }
        assert!(!self.contains(path));
        if self.replace_created_dir.replace(false) {
            self.put(path, attributes(0o100640, 31));
        } else {
            self.put(path, attributes(0o40000 | mode.unwrap_or(0o755), 0));
        }
        if self.lose_mkdir_reply.replace(false) {
            return Err(SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Mkdir,
                error: io::ErrorKind::ConnectionReset.into(),
            });
        }
        Ok(())
    }

    async fn remove(
        &self,
        path: &[u8],
        expected: &FileAttributes,
        link_target: Option<&SftpString>,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        let current = self.entries.borrow()[path].clone();
        assert!(same_named_entry(expected, &current));
        assert_eq!(self.links.borrow().get(path), link_target);
        self.removals.borrow_mut().push(path.to_vec());
        if directory {
            let prefix = [path, b"/"].concat();
            if self
                .entries
                .borrow()
                .keys()
                .any(|key| key.starts_with(&prefix))
            {
                return Err(SftpMutation::Failed(io::Error::from(
                    io::ErrorKind::DirectoryNotEmpty,
                )));
            }
        }
        assert!(self.entries.borrow_mut().remove(path).is_some());
        self.payloads.borrow_mut().remove(path);
        if let Some(cancel) = &self.cancel_at_remove {
            cancel.store(true, Ordering::Relaxed);
            cancelled.expect("cancellation receiver").await.unwrap();
        }
        if self.lose_remove_reply.replace(false) {
            return Err(SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Remove,
                error: io::Error::from(io::ErrorKind::ConnectionReset),
            });
        }
        Ok(())
    }

    async fn chmod(
        &self,
        path: &SftpPath,
        expected: &FileAttributes,
        _: Option<&SftpString>,
        mode: u32,
        _: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        let mut attributes = self
            .stat(path.as_bytes())
            .await
            .map_err(SftpMutation::Failed)?;
        assert!(same_named_entry(expected, &attributes));
        attributes.permissions = attributes
            .permissions
            .map(|permissions| permissions & !0o7777 | mode);
        self.put(path.as_bytes(), attributes);
        if let Some(operation) = self.lose_chmod_evidence.take() {
            return Err(SftpMutation::OutcomeUnknown {
                operation,
                error: io::ErrorKind::ConnectionReset.into(),
            });
        }
        Ok(())
    }

    async fn trash(
        worker: &mut Worker<'_, Self>,
        source: &crate::operations::preview::SftpPreviewEntry,
        approved: &crate::operations::trash::ApprovedTrash,
        result: &mut EntryResult,
    ) -> Result<()> {
        let remote = worker.endpoints.source;
        if let Some(failure) = remote.trash_failure.take() {
            return Err(worker.trash_failure(failure, &approved.info, result));
        }
        let attributes = remote
            .entries
            .borrow_mut()
            .remove(source.path.as_bytes())
            .unwrap();
        assert!(same_named_entry(&attributes, &source.attributes));
        remote.put(approved.payload.as_bytes(), attributes);
        let target = remote.links.borrow_mut().remove(source.path.as_bytes());
        assert_eq!(target, source.link_target);
        if let Some(target) = target {
            remote
                .links
                .borrow_mut()
                .insert(approved.payload.as_bytes().into(), target);
        }
        Ok(())
    }

    async fn create_empty(
        worker: &mut Worker<'_, Self>,
        destination: &SftpPath,
        _: &mut EntryResult,
    ) -> Result<()> {
        assert!(!worker.endpoints.source.contains(destination.as_bytes()));
        worker
            .endpoints
            .source
            .put(destination.as_bytes(), attributes(0o100600, 0));
        Ok(())
    }

    async fn rename(
        &self,
        source: &SftpPath,
        expected: &FileAttributes,
        link: Option<&SftpString>,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        _: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        let (source, destination) = (source.as_bytes(), destination.as_bytes());
        self.renames
            .borrow_mut()
            .push((source.into(), destination.into()));
        assert!(same_named_entry(
            expected,
            &self.stat(source).await.unwrap()
        ));
        assert_eq!(self.links.borrow().get(source), link);
        assert_eq!(self.contains(destination), previous.is_some());
        let fault = self.rename_fault.take();
        match fault {
            Some(RenameFault::CrossDevice) => {
                return Err(SftpMutation::Failed(io::ErrorKind::CrossesDevices.into()));
            }
            Some(RenameFault::SameObject) => return Ok(()),
            Some(RenameFault::LateCollision) => {
                assert!(previous.is_none());
                self.put(destination, attributes(0o100644, 42));
                return Err(SftpMutation::Failed(io::ErrorKind::AlreadyExists.into()));
            }
            _ => {}
        }
        rename_tree(&mut self.entries.borrow_mut(), source, destination);
        rename_tree(&mut self.links.borrow_mut(), source, destination);
        if matches!(fault, Some(RenameFault::LostReply)) {
            return Err(SftpMutation::OutcomeUnknown {
                operation: SftpRequest::Rename,
                error: io::ErrorKind::ConnectionReset.into(),
            });
        }
        Ok(())
    }

    async fn copy_remote(
        worker: &mut Worker<'_, Self>,
        source: &Item,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        streamed: bool,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded> {
        let remote = worker.endpoints.for_path(destination);
        remote.copy_routes.borrow_mut().push(streamed);
        if !streamed && remote.copy_unsupported.get() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "copy-data unavailable").into());
        }
        assert_eq!(remote.contains(destination.as_bytes()), previous.is_some());
        let attributes = source.attributes.clone().unwrap();
        remote.put(destination.as_bytes(), attributes.clone());
        if let Some(target) = &source.link_target {
            remote
                .links
                .borrow_mut()
                .insert(destination.as_bytes().into(), target.clone());
        } else {
            result.bytes = attributes.size.unwrap();
        }
        if worker.endpoints.destination.is_some() {
            worker.progress(
                source,
                &OperationPath::Sftp(destination.clone()),
                Stage::Committed,
                result.bytes,
            );
        }
        Ok(payload::upload::Uploaded {
            attributes,
            link_target: source.link_target.clone(),
        })
    }

    async fn upload(
        worker: &mut Worker<'_, Self>,
        source: &Entry,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded> {
        let remote = worker.endpoints.source;
        remote
            .publications
            .borrow_mut()
            .push(OperationPath::Sftp(destination.clone()));
        assert_eq!(remote.contains(destination.as_bytes()), previous.is_some());
        let link_target = source.link_target.as_ref().map(|target| {
            let target = SftpString::from(target.as_os_str().as_encoded_bytes());
            remote
                .links
                .borrow_mut()
                .insert(destination.as_bytes().into(), target.clone());
            target
        });
        let (mode, size) = link_target.as_ref().map_or_else(
            || (0o100644, source.size.unwrap()),
            |target| (0o120777, target.as_bytes().len() as u64),
        );
        let attrs = attributes(mode, size);
        remote.put(destination.as_bytes(), attrs.clone());
        result.bytes = if link_target.is_none() { size } else { 0 };
        Ok(payload::upload::Uploaded {
            attributes: attrs,
            link_target,
        })
    }

    async fn download(
        worker: &mut Worker<'_, Self>,
        source: &SftpPath,
        attrs: &FileAttributes,
        destination: &Path,
        previous: Option<&Entry>,
        result: &mut EntryResult,
    ) -> Result<Entry> {
        let remote = worker.endpoints.source;
        if !same_named_entry(attrs, &remote.stat(source.as_bytes()).await?) {
            return Err(safety::changed("SFTP source changed since approval"));
        }
        remote
            .publications
            .borrow_mut()
            .push(OperationPath::Local(destination.into()));
        if remote.collide_once.replace(false) {
            fs::write(destination, b"contender")?;
            return Err(safety::changed("Destination appeared before publication"));
        }
        assert_eq!(destination.exists(), previous.is_some());
        let payloads = remote.payloads.borrow();
        let bytes = payloads
            .get(source.as_bytes())
            .map_or(b"payload".as_slice(), Vec::as_slice);
        native::write_fixture_download(destination, bytes, attrs.mtime)?;
        let committed = crate::fs::inspect(destination);
        result.bytes = committed.size.unwrap();
        Ok(committed)
    }
}

fn rename_tree<T>(entries: &mut BTreeMap<Vec<u8>, T>, source: &[u8], destination: &[u8]) {
    let mut moved = Vec::new();
    let prefix = [source, b"/"].concat();
    let names: Vec<_> = entries
        .keys()
        .filter(|name| *name == source || name.starts_with(&prefix))
        .cloned()
        .collect();
    for name in names {
        let target = [destination, &name[source.len()..]].concat();
        moved.push((target, entries.remove(&name).unwrap()));
    }
    entries.extend(moved);
}

pub(super) fn attributes(permissions: u32, size: u64) -> FileAttributes {
    FileAttributes {
        permissions: Some(permissions),
        size: Some(size),
        mtime: Some(42),
        ..Default::default()
    }
}

pub(super) fn remote_path(raw: &[u8]) -> SftpPath {
    SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse("fixture@host").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

pub(super) fn download(remote: &Remote, local: &Path, names: &[&[u8]]) -> Plan {
    let mut plan = Plan::mkdir(local.into());
    plan.operation = Operation::Move;
    plan.sftp = Some(SftpPlan {
        source: Some(remote_path(b"/source")),
        destination: None,
        route: SftpRoute::Download,
        options: Options::default(),
    });
    for name in names {
        let path = remote_path(b"/source").child(name).unwrap();
        let attrs = remote.entries.borrow()[path.as_bytes()].clone();
        plan.operands.push(Item::remote(&path, attrs).entry);
    }
    plan
}

pub(super) fn same_endpoint(
    remote: &Remote,
    names: &[&[u8]],
    operation: Operation,
    route: SftpRoute,
) -> Plan {
    let mut plan = download(remote, Path::new("unused"), names);
    let sftp = plan.sftp.as_mut().unwrap();
    sftp.route = route;
    sftp.destination = Some(remote_path(b"/target"));
    plan.destination = None;
    plan.operation = operation;
    plan
}

pub(super) fn upload(source: &Path, operation: Operation) -> Plan {
    let mut plan = Plan::paths(operation, vec![source.into()], Some(source.into())).unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(b"/target")),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    plan
}

pub(super) async fn run(
    plan: &Plan,
    session: &Remote,
    cancel: &AtomicBool,
    notify: impl FnMut(Event) -> Decision,
) -> Record {
    execute_with_transport(plan, Options::default(), cancel, session, notify).await
}

pub(super) fn no_conflict(event: Event) -> Decision {
    assert!(!matches!(event, Event::Conflict { .. }));
    Decision::Skip
}

pub(super) fn outcomes(record: &Record) -> Vec<Outcome> {
    record.entries.iter().map(|entry| entry.outcome).collect()
}

pub(super) fn remote_tree() -> Remote {
    let remote = Remote::default();
    for path in [
        b"/".as_slice(),
        b"/source",
        b"/source/tree",
        b"/source/tree/nested",
    ] {
        remote.directory(path);
    }
    remote.put(b"/source/tree/nested/file", attributes(0o100644, 7));
    remote
}
