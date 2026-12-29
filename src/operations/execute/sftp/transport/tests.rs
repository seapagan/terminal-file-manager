use super::*;
use russh_sftp::{
    protocol::{Attrs, File, Handle, Name, Status, StatusCode, Version},
    server::{Handler, StatusReply},
};
use std::{collections::HashMap, sync::Mutex};

const ROOT: &[u8] = b"/fixture-\xff";
const LEAF: &[u8] = b"link-\xfe";
const LINK: &[u8] = b"/fixture-\xff/link-\xfe";
const COPIED: &[u8] = b"/fixture-\xff/copied-link";
const EMPTY: &[u8] = b"/fixture-\xff/empty-\xfb";
pub(in crate::operations::execute::sftp) const MOVED: &[u8] = b"/fixture-\xff/moved-\xfc";
pub(in crate::operations::execute::sftp) const TARGET: &[u8] = b"../missing-\xfd";
const HANDLE: &[u8] = b"directory-\xff";

#[tokio::test]
async fn session_adapter_preserves_raw_listing_and_link_operands() {
    let (session, peer) = crate::ssh::test_sftp::connect(DirectoryPeer::listing()).await;
    assert!(!TransferTransport::is_closed(&session));
    let entries: Vec<_> = TransferTransport::list(&session, ROOT, None)
        .await
        .unwrap()
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0.kind, EntryKind::Link);
    assert_eq!(entries[0].0.remote_path(), Some(LINK));
    let Err(missing) = TransferTransport::list(&session, b"/missing", None).await else {
        panic!("missing directory unexpectedly listed");
    };
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let attrs = TransferTransport::stat(&session, LINK, None).await.unwrap();
    assert_eq!(attrs.permissions, Some(0o120777));
    let target = TransferTransport::read_link(&session, LINK, None)
        .await
        .unwrap();
    assert_eq!(target.as_bytes(), TARGET);
    #[cfg(unix)]
    download_link(&session, entries[0].0.clone()).await;
    copy_link(&session, entries.into_iter().next().unwrap().0).await;
    rename_link(&session, &attrs, &target).await;
    mutate_entries(&session, &attrs).await;
    crate::ssh::test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn session_adapter_publishes_an_exclusively_staged_empty_file() {
    use crate::{
        operations::backend::SftpPlan,
        ssh::test_sftp::{self, copy_peer},
    };

    let (wire, observed) = copy_peer::adapter_peer(copy_peer::State::default());
    let (session, peer) = test_sftp::connect(wire).await;
    let root = remote_path(&session, b"/parent");
    let target = OperationPath::Sftp(remote_path(&session, copy_peer::EMPTY_FILE));
    let mut plan = Plan::mkdir("unused".into());
    plan.operation = Operation::CreateFile;
    plan.destination = None;
    plan.incoming_name = Some("empty-file".into());
    plan.sftp = Some(SftpPlan {
        source: Some(root.clone()),
        destination: Some(root),
        route: SftpRoute::Standalone,
        options: Options::default(),
    });

    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |_| Decision::Replace,
    )
    .await;

    assert_eq!(record.entries.len(), 1);
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::Completed, "{record:?}");
    assert_eq!(entry.destination.as_ref(), Some(&target));
    assert_eq!(entry.bytes, 0);
    let published = TransferTransport::stat(&session, copy_peer::EMPTY_FILE, None)
        .await
        .unwrap();
    assert_eq!(published.file_type(), FileType::File);
    assert_eq!(published.size, Some(0));
    {
        let observed = observed.lock().unwrap();
        assert!(observed.published);
        assert_eq!(observed.writes, 0);
        assert!(observed.bytes.is_empty());
    }
    test_sftp::finish(session, peer).await;
}

async fn mutate_entries(session: &Session, link: &FileAttributes) {
    TransferTransport::mkdir(session, EMPTY, None, None)
        .await
        .unwrap();
    let directory = TransferTransport::stat(session, EMPTY, None).await.unwrap();
    assert_eq!(directory.file_type(), FileType::Dir);
    let path = remote_path(session, EMPTY);
    TransferTransport::chmod(session, &path, &directory, None, 0o700, None)
        .await
        .unwrap();
    let directory = TransferTransport::stat(session, EMPTY, None).await.unwrap();
    assert_eq!(directory.permissions, Some(0o40700));
    TransferTransport::remove(session, EMPTY, &directory, None, true, None)
        .await
        .unwrap();
    TransferTransport::remove(
        session,
        MOVED,
        link,
        Some(&SftpString::from(TARGET)),
        false,
        None,
    )
    .await
    .unwrap();
    for path in [EMPTY, MOVED] {
        let error = TransferTransport::stat(session, path, None)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}

async fn copy_link(session: &Session, entry: Entry) {
    use crate::operations::backend::SftpPlan;

    let mut plan = Plan::mkdir("unused".into());
    plan.operation = Operation::Copy;
    plan.destination = None;
    plan.incoming_name = Some("copied-link".into());
    let root = remote_path(session, ROOT);
    plan.sftp = Some(SftpPlan {
        source: Some(root.clone()),
        destination: Some(root),
        route: SftpRoute::SameEndpoint,
        options: Options::default(),
    });
    plan.operands.push(entry);
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        session,
        |_| Decision::Replace,
    )
    .await;
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    for path in [LINK, COPIED] {
        let target = TransferTransport::read_link(session, path, None)
            .await
            .unwrap();
        assert_eq!(target.as_bytes(), TARGET);
    }
}

async fn rename_link(session: &Session, attrs: &FileAttributes, target: &SftpString) {
    let source = remote_path(session, LINK);
    let destination = remote_path(session, MOVED);
    TransferTransport::rename(
        session,
        &source,
        attrs,
        Some(target),
        &destination,
        None,
        None,
    )
    .await
    .unwrap();
    let error = TransferTransport::stat(session, LINK, None)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        TransferTransport::read_link(session, MOVED, None)
            .await
            .unwrap(),
        *target
    );
}

pub(in crate::operations::execute::sftp) fn remote_path(session: &Session, raw: &[u8]) -> SftpPath {
    SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        raw,
    )
    .unwrap()
}

#[cfg(unix)]
async fn download_link(session: &Session, entry: Entry) {
    use crate::operations::backend::SftpPlan;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

    let root = tempfile::tempdir().unwrap();
    let source = remote_path(session, ROOT);
    let mut plan = Plan::mkdir(root.path().into());
    plan.operation = Operation::Copy;
    // Darwin filesystems can reject non-Unicode filenames. Keep the remote
    // operand and link target byte-exact and give the native copy a valid name.
    let name = if cfg!(target_os = "macos") {
        plan.incoming_name = Some("downloaded-link".into());
        OsStr::new("downloaded-link")
    } else {
        OsStr::from_bytes(LEAF)
    };
    plan.sftp = Some(SftpPlan {
        source: Some(source),
        destination: None,
        route: SftpRoute::Download,
        options: Options::default(),
    });
    plan.operands.push(entry);
    let mut phases = Vec::new();
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        session,
        |event| {
            if let Event::Progress { stage, .. } = event {
                phases.push(stage);
            }
            Decision::Replace
        },
    )
    .await;
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    let link = std::fs::read_link(root.path().join(name)).unwrap();
    assert_eq!(link.as_os_str().as_bytes(), TARGET);
    assert!(phases.contains(&Stage::Verified));
    assert!(phases.contains(&Stage::Committed));
}

#[cfg(unix)]
#[tokio::test]
async fn session_adapter_uploads_a_native_dangling_link() {
    use crate::{operations::backend::SftpPlan, ssh::test_sftp};
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt as _, fs::symlink},
    };

    let local = tempfile::tempdir().unwrap();
    let path = local.path().join("copied-link");
    symlink(OsStr::from_bytes(TARGET), &path).unwrap();
    let (session, peer) = test_sftp::connect(DirectoryPeer::default()).await;
    let mut plan = Plan::paths(
        Operation::Copy,
        vec![path.clone()],
        Some(local.path().into()),
    )
    .unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(&session, ROOT)),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    let record = execute_with_transport(
        &plan,
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |_| Decision::Replace,
    )
    .await;
    assert_eq!(record.entries[0].outcome, Outcome::Completed, "{record:?}");
    let remote = TransferTransport::read_link(&session, COPIED, None)
        .await
        .unwrap();
    assert_eq!(remote.as_bytes(), TARGET);
    assert_eq!(fs::read_link(path).unwrap().as_os_str().as_bytes(), TARGET);
    test_sftp::finish(session, peer).await;
}

#[derive(Clone, Default)]
pub(in crate::operations::execute::sftp) struct DirectoryPeer {
    read: bool,
    target: Arc<Mutex<Option<&'static [u8]>>>,
    links: Arc<Mutex<Vec<SftpString>>>,
    directory: Arc<Mutex<Option<u32>>>,
    late_mkdir: Option<mkdir::LateMkdir>,
    keep_both: Option<keep_both::Lookup>,
}

impl Handler for DirectoryPeer {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected request in the directory adapter fixture");
    }

    async fn init(
        &mut self,
        _: u32,
        _: HashMap<String, String>,
    ) -> std::result::Result<Version, Self::Error> {
        if let Some(lookup) = &self.keep_both {
            lookup.initialized();
        }
        let mut version = Version::new();
        version.extensions.insert(
            "symlink-order@rjk.greenend.org.uk".into(),
            "linkpath-targetpath".into(),
        );
        Ok(version)
    }

    async fn opendir(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Handle, Self::Error> {
        if path.as_bytes() == b"/missing" {
            return Err(StatusCode::NoSuchFile.into());
        }
        assert_eq!(path.as_bytes(), ROOT);
        Ok(Handle {
            id,
            handle: HANDLE.into(),
        })
    }

    async fn readdir(
        &mut self,
        id: u32,
        handle: russh_sftp::protocol::SftpHandle,
    ) -> std::result::Result<Name, Self::Error> {
        assert_eq!(handle.as_bytes(), HANDLE);
        if std::mem::replace(&mut self.read, true) {
            return Err(StatusCode::Eof.into());
        }
        Ok(Name {
            id,
            files: self.list_links(),
        })
    }

    async fn close(
        &mut self,
        id: u32,
        handle: russh_sftp::protocol::SftpHandle,
    ) -> std::result::Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), HANDLE);
        assert!(self.read);
        Ok(ok(id))
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Attrs, Self::Error> {
        if let Some(attrs) = self.observe_keep_both(path.as_bytes()) {
            return Ok(Attrs { id, attrs });
        }
        let attrs = match path.as_bytes() {
            b"/" | ROOT => directory_attrs(),
            mkdir::DESTINATION if let Some(late) = &self.late_mkdir => late.attributes().await?,
            EMPTY | mkdir::SECOND => {
                let mode = self
                    .directory
                    .lock()
                    .unwrap()
                    .ok_or(StatusCode::NoSuchFile)?;
                FileAttributes {
                    permissions: Some(mode),
                    ..directory_attrs()
                }
            }
            _ => {
                self.require_link(&path)?;
                link_attrs()
            }
        };
        Ok(Attrs { id, attrs })
    }

    async fn readlink(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Name, Self::Error> {
        self.require_link(&path)?;
        Ok(Name {
            id,
            files: vec![File::dummy(self.target.lock().unwrap().unwrap_or(TARGET))],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        destination: SftpString,
    ) -> std::result::Result<Status, Self::Error> {
        self.assert_rename_target(&destination);
        self.remove_link(&source)?;
        self.add_link(destination);
        Ok(ok(id))
    }

    async fn symlink(
        &mut self,
        id: u32,
        path: SftpString,
        target: SftpString,
    ) -> std::result::Result<Status, Self::Error> {
        assert_eq!(target.as_bytes(), TARGET);
        assert!(private_link_path(path.as_bytes()));
        self.add_link(path);
        Ok(ok(id))
    }

    async fn remove(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Status, Self::Error> {
        assert!(matches!(path.as_bytes(), LINK | MOVED) || private_link_path(path.as_bytes()));
        self.remove_link(&path)?;
        Ok(ok(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> std::result::Result<Status, Self::Error> {
        self.create_directory(id, path.as_bytes(), attrs).await
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> std::result::Result<Status, Self::Error> {
        self.change_directory_mode(path.as_bytes(), attrs.permissions);
        Ok(ok(id))
    }

    async fn rmdir(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Status, Self::Error> {
        assert_eq!(path.as_bytes(), EMPTY);
        assert!(self.directory.lock().unwrap().take().is_some());
        Ok(ok(id))
    }
}

impl DirectoryPeer {
    fn listing() -> Self {
        Self {
            links: Arc::new(Mutex::new(vec![LINK.into()])),
            ..Self::default()
        }
    }

    fn require_link(&self, path: &SftpString) -> std::result::Result<(), StatusReply> {
        assert!(
            self.keep_both.is_some()
                || matches!(path.as_bytes(), LINK | MOVED | COPIED)
                || private_link_path(path.as_bytes())
        );
        self.link_exists(path)
            .then_some(())
            .ok_or_else(|| StatusCode::NoSuchFile.into())
    }

    fn add_link(&self, link: SftpString) {
        let mut links = self.links.lock().unwrap();
        assert!(!links.contains(&link));
        links.push(link);
    }

    fn remove_link(&self, link: &SftpString) -> std::result::Result<(), StatusReply> {
        let mut links = self.links.lock().unwrap();
        let position = links
            .iter()
            .position(|path| path == link)
            .ok_or(StatusCode::NoSuchFile)?;
        links.swap_remove(position);
        Ok(())
    }
}

fn private_link_path(path: &[u8]) -> bool {
    path.starts_with(b"/fixture-\xff/.tfm-stage-")
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

fn link_attrs() -> FileAttributes {
    FileAttributes {
        permissions: Some(0o120777),
        size: Some(TARGET.len() as u64),
        ..Default::default()
    }
}

fn directory_attrs() -> FileAttributes {
    FileAttributes {
        permissions: Some(0o40755),
        ..Default::default()
    }
}

mod relay;

mod alias_evidence;
#[cfg(unix)]
mod download;
mod keep_both;
mod mkdir;
