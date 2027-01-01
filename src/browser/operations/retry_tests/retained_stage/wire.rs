use russh_sftp::{
    protocol::{
        Attrs, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
        StatusCode, Version,
    },
    server::{Handler, StatusReply},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub(super) struct Wire {
    state: Arc<Mutex<BTreeMap<Vec<u8>, Entry>>>,
    listed: bool,
    hold: Arc<Mutex<Option<(Reply, crate::ssh::test_sftp::Gate)>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::browser::operations::retry_tests) enum Reply {
    LinkTarget,
    PublishedLinkAttributes,
    Publish,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) data: Vec<u8>,
    pub(super) mode: u32,
    pub(super) writes: u32,
    atime: u32,
    mtime: u32,
}

impl Entry {
    fn new(mode: u32, data: &[u8]) -> Self {
        Self {
            data: data.into(),
            mode,
            writes: 0,
            atime: 10,
            mtime: 20,
        }
    }

    fn attrs(&self) -> FileAttributes {
        FileAttributes {
            permissions: Some(self.mode),
            size: Some(self.data.len() as u64),
            atime: Some(self.atime),
            mtime: Some(self.mtime),
            ..Default::default()
        }
    }
}

impl Wire {
    pub(super) fn hold_reply(&self, reply: Reply, gate: crate::ssh::test_sftp::Gate) {
        assert!(self.hold.lock().unwrap().replace((reply, gate)).is_none());
    }

    async fn release_reply(&self, reply: Reply) {
        let gate = {
            let mut hold = self.hold.lock().unwrap();
            if hold
                .as_ref()
                .is_some_and(|(expected, _)| *expected == reply)
            {
                hold.take().map(|(_, gate)| gate)
            } else {
                None
            }
        };
        if let Some(gate) = gate {
            gate.wait().await;
        }
    }

    pub(super) fn seed(&self, path: &[u8], mode: u32, data: &[u8]) {
        self.state
            .lock()
            .unwrap()
            .insert(path.into(), Entry::new(mode, data));
    }

    pub(super) fn entry(&self, path: &[u8]) -> Option<Entry> {
        self.state.lock().unwrap().get(path).cloned()
    }

    pub(super) fn snapshot(&self) -> BTreeMap<Vec<u8>, Entry> {
        self.state.lock().unwrap().clone()
    }

    fn set(&self, id: u32, path: &[u8], attrs: FileAttributes) -> Result<Status, StatusReply> {
        let mut entries = self.state.lock().unwrap();
        let entry = entries.get_mut(path).ok_or(StatusCode::NoSuchFile)?;
        if let Some(mode) = attrs.permissions {
            entry.mode = (entry.mode & !0o7777) | (mode & 0o7777);
        }
        entry.atime = attrs.atime.unwrap_or(entry.atime);
        entry.mtime = attrs.mtime.unwrap_or(entry.mtime);
        Ok(ok(id))
    }
}

impl Handler for Wire {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        version.extensions.insert(
            "symlink-order@rjk.greenend.org.uk".into(),
            "linkpath-targetpath".into(),
        );
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = {
            let entries = self.state.lock().unwrap();
            entries
                .get(path.as_bytes())
                .or_else(|| {
                    entries
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(path.as_bytes()))
                        .map(|(_, entry)| entry)
                })
                .ok_or(StatusCode::NoSuchFile)?
                .attrs()
        };
        if path.as_bytes() == b"/target/link" {
            self.release_reply(Reply::PublishedLinkAttributes).await;
        }
        Ok(Attrs { id, attrs })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        self.lstat(id, handle.as_bytes().into()).await
    }

    async fn symlink(
        &mut self,
        id: u32,
        path: SftpString,
        target: SftpString,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.state.lock().unwrap();
        if entries
            .keys()
            .any(|key| key.eq_ignore_ascii_case(path.as_bytes()))
        {
            return Err(StatusCode::Failure.into());
        }
        entries.insert(
            path.as_bytes().into(),
            Entry::new(0o120777, target.as_bytes()),
        );
        Ok(ok(id))
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let entry = self.entry(path.as_bytes()).ok_or(StatusCode::NoSuchFile)?;
        assert_eq!(entry.mode & 0o170000, 0o120000);
        self.release_reply(Reply::LinkTarget).await;
        Ok(Name {
            id,
            files: vec![File::dummy(entry.data)],
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        if self.entry(path.as_bytes()).is_none() {
            return Err(StatusCode::NoSuchFile.into());
        }
        self.listed = false;
        Ok(Handle {
            id,
            handle: path.as_bytes().into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        if std::mem::replace(&mut self.listed, true) {
            return Err(StatusCode::Eof.into());
        }
        let entries = self.state.lock().unwrap();
        let files = entries
            .iter()
            .filter_map(|(path, entry)| {
                let separator = path.iter().rposition(|byte| *byte == b'/')?;
                let (parent, suffix) = path.split_at(separator);
                let name = &suffix[1..];
                let parent = if parent.is_empty() { b"/" } else { parent };
                (parent == handle.as_bytes() && !name.is_empty())
                    .then(|| File::new(name, entry.attrs()))
            })
            .collect();
        Ok(Name { id, files })
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.state.lock().unwrap();
        if entries.contains_key(path.as_bytes()) {
            return Err(StatusCode::Failure.into());
        }
        entries.insert(
            path.as_bytes().into(),
            Entry::new(0o040000 | attrs.permissions.unwrap(), b""),
        );
        Ok(ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut entries = self.state.lock().unwrap();
        if flags.contains(OpenFlags::CREATE) {
            assert!(flags.contains(OpenFlags::EXCLUDE));
            if entries
                .keys()
                .any(|key| key.eq_ignore_ascii_case(path.as_bytes()))
            {
                return Err(StatusCode::Failure.into());
            }
            entries.insert(path.as_bytes().into(), Entry::new(0o100600, b""));
        }
        assert!(entries.contains_key(path.as_bytes()));
        Ok(Handle {
            id,
            handle: path.as_bytes().into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut entries = self.state.lock().unwrap();
        let entry = entries.get_mut(handle.as_bytes()).unwrap();
        assert_eq!(offset, entry.data.len() as u64);
        entry.data.extend(data);
        entry.writes += 1;
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(ok(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.set(id, handle.as_bytes(), attrs)
    }

    async fn setstat(
        &mut self,
        id: u32,
        name: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.set(id, name.as_bytes(), attrs)
    }

    async fn rename(
        &mut self,
        id: u32,
        old: SftpString,
        new: SftpString,
    ) -> Result<Status, Self::Error> {
        {
            let mut entries = self.state.lock().unwrap();
            assert!(
                !entries
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(new.as_bytes()))
            );
            let stage = entries.remove(old.as_bytes()).expect("verified stage");
            entries.insert(new.as_bytes().into(), stage);
        }
        self.release_reply(Reply::Publish).await;
        Ok(ok(id))
    }
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
