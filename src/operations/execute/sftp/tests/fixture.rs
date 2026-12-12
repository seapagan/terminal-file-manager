use super::*;
use crate::operations::backend::SftpPlan;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
};

#[derive(Default)]
pub(super) struct Remote {
    pub(super) entries: RefCell<BTreeMap<Vec<u8>, FileAttributes>>,
    pub(super) links: RefCell<BTreeMap<Vec<u8>, SftpString>>,
    pub(super) publications: RefCell<Vec<OperationPath>>,
    pub(super) removals: RefCell<Vec<Vec<u8>>>,
    pub(super) collide_once: Cell<bool>,
    pub(super) lose_remove_reply: Cell<bool>,
    pub(super) cancel_at_remove: Option<Arc<AtomicBool>>,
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

    async fn stat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.entries
            .borrow()
            .get(path)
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
    ) -> io::Result<impl Iterator<Item = Entry> + use<>> {
        let prefix = [path, b"/"].concat();
        let mut entries = Vec::new();
        for (name, attrs) in self.entries.borrow().iter() {
            if let Some(child) = name.strip_prefix(prefix.as_slice())
                && !child.contains(&b'/')
            {
                entries.push(Entry::from_sftp_metadata(
                    name.as_slice().into(),
                    child.into(),
                    attrs.clone(),
                    0,
                ));
            }
        }
        Ok(entries.into_iter())
    }

    async fn mkdir(
        &self,
        path: &[u8],
        _: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
        assert!(!self.contains(path));
        self.directory(path);
        Ok(())
    }

    async fn remove(
        &self,
        path: &[u8],
        _: &FileAttributes,
        directory: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> std::result::Result<(), SftpMutation> {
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
        if let Some(cancel) = &self.cancel_at_remove {
            cancel.store(true, Ordering::Relaxed);
            cancelled.expect("cancellation receiver").await.unwrap();
        }
        if self.lose_remove_reply.replace(false) {
            return Err(SftpMutation::OutcomeUnknown {
                operation: "SFTP REMOVE",
                error: io::Error::from(io::ErrorKind::ConnectionReset),
            });
        }
        Ok(())
    }

    async fn upload(
        worker: &mut Worker<'_, Self>,
        source: &Entry,
        destination: &SftpPath,
        previous: Option<&FileAttributes>,
        result: &mut EntryResult,
    ) -> Result<payload::upload::Uploaded> {
        let remote = worker.session;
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
        let remote = worker.session;
        assert_eq!(remote.stat(source.as_bytes()).await?.size, attrs.size);
        remote
            .publications
            .borrow_mut()
            .push(OperationPath::Local(destination.into()));
        if remote.collide_once.replace(false) {
            fs::write(destination, b"contender")?;
            return Err(safety::changed("Destination appeared before publication"));
        }
        assert_eq!(destination.exists(), previous.is_some());
        fs::write(destination, b"payload")?;
        let committed = crate::fs::inspect(destination);
        result.bytes = committed.size.unwrap();
        Ok(committed)
    }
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
