use super::*;

mod exec;
mod failures;
mod home_paths;
mod revalidation;
mod volume;
use crate::ssh::test_sftp::{self, ExecReply};
use russh_sftp::{
    protocol::{Attrs, Data, File, Handle, Name, OpenFlags, SftpHandle, Status},
    server::{Handler, StatusReply},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

const ROOT: &[u8] = b"10 1 8:1 / / rw - ext4 root rw\n";
const SHM: &[u8] = b"20 10 0:27 / /dev/shm rw - tmpfs shm rw\n";
const UNRELATED: &[u8] = b"30 10 0:88 / /unrelated rw - tmpfs other rw\n";
const HOME: &[u8] = b"/home/u";
pub(in crate::operations) const SOURCE: &[u8] = b"/home/u/source-\xff";
const VOLUME_LINK: &[u8] = b"/dev/shm/link-\xff";
const STATUS: &[u8] = b"Name:\tfixture\nUid:\t1000\t1000\t1000\t1000\n";
const TARGET: &[u8] = b"../missing-\xfe";

#[tokio::test]
async fn home_setup_is_read_only_and_freezes_matching_recovery_names() {
    let (session, endpoint) = connect_fixture().await;
    let source = remote(&session, SOURCE);
    let environment = session
        .trash_environment(&AtomicBool::new(false))
        .await
        .unwrap();
    let store = qualify_fixture(&session, &source, &environment)
        .await
        .unwrap();
    assert_eq!(store.root.as_bytes(), b"/home/u/.local/share/Trash");
    assert_eq!(store.original, SOURCE);
    assert_eq!(
        store
            .missing
            .iter()
            .map(SftpPath::as_bytes)
            .collect::<Vec<_>>(),
        [
            b"/home/u/.local".as_slice(),
            b"/home/u/.local/share",
            b"/home/u/.local/share/Trash",
            b"/home/u/.local/share/Trash/files",
            b"/home/u/.local/share/Trash/info",
        ]
    );
    let pair = store.approve_pair(&source).unwrap();
    assert_ne!(pair.payload, pair.info);
    assert_eq!(
        pair.info.filename().strip_suffix(b".trashinfo"),
        Some(pair.payload.filename())
    );
    assert!(
        store
            .revalidate(&session, &source, &AtomicBool::new(false))
            .await
            .unwrap()
            .missing
            .len()
            == 5
    );

    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn private_volume_uses_mount_relative_raw_link_and_rejects_retargeting() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, VOLUME_LINK);
    let store = qualify_fixture(&session, &source, &environment())
        .await
        .unwrap();
    assert_eq!(store.root.as_bytes(), b"/dev/shm/.Trash-1000");
    assert_eq!(store.original, b"link-\xff");
    assert_eq!(store.link_target.as_ref().unwrap().as_bytes(), TARGET);
    peer.setup(&store);
    assert!(
        store
            .revalidate(&session, &source, &AtomicBool::new(false))
            .await
            .unwrap()
            .missing
            .is_empty()
    );
    peer.0.lock().unwrap().target = b"../missing-\xfd";
    assert!(
        store
            .revalidate(&session, &source, &AtomicBool::new(false))
            .await
            .is_err()
    );
    test_sftp::finish(session, endpoint).await;
}

#[test]
fn mount_matching_rejects_aliases_and_honours_raw_component_boundaries() {
    let bytes = [
        ROOT,
        SHM,
        b"40 10 8:1 /subtree /home/a\\040b rw - ext4 root rw\n",
    ]
    .concat();
    let mounts = Mounts::parse(&bytes).unwrap();
    assert_eq!(mounts.at(b"/home/a b/item").unwrap().id, 40);
    assert_eq!(mounts.at(b"/home/a bad/item").unwrap().id, 10);
    assert!(mounts.contains_mount(b"/home", true));
    assert!(!mounts.contains_mount(b"/home", false));
    let stacked = [
        bytes.as_slice(),
        b"50 10 8:1 / /home/a\\040b rw - ext4 root rw\n",
    ]
    .concat();
    assert!(
        Mounts::parse(&stacked)
            .unwrap()
            .at(b"/home/a b/item")
            .is_err()
    );
}

#[tokio::test]
async fn namespace_mismatch_and_unsafe_setup_fail_before_mutation() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let mut exec = environment();
    exec.view.mount_namespace = b"mnt:[999]".to_vec();
    assert_eq!(
        qualify_fixture(&session, &remote(&session, SOURCE), &exec)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    peer.0
        .lock()
        .unwrap()
        .entries
        .insert(b"/dev/shm".to_vec(), attrs(0o40755, 0));
    assert_eq!(
        qualify_fixture(&session, &remote(&session, VOLUME_LINK), &environment())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
    test_sftp::finish(session, endpoint).await;
}

fn remote(session: &Session, path: &[u8]) -> SftpPath {
    SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        path,
    )
    .unwrap()
}

async fn qualify_fixture(
    session: &Session,
    source: &SftpPath,
    exec: &Environment,
) -> io::Result<Store> {
    qualify(session, source, exec, &AtomicBool::new(false)).await
}

fn environment() -> Environment {
    Environment {
        home: HOME.into(),
        data: Vec::new(),
        offset: time::UtcOffset::UTC,
        view: View {
            mount_namespace: b"mnt:[42]".into(),
            user_namespace: b"user:[43]".into(),
            uid: 1000,
            mounts: [ROOT, SHM].concat(),
        },
    }
}

#[derive(Clone)]
pub(in crate::operations) struct Peer(Arc<Mutex<State>>);

struct State {
    mounts: Vec<u8>,
    mount_reads: usize,
    entries: BTreeMap<Vec<u8>, FileAttributes>,
    target: &'static [u8],
    setup: Option<(StatusCode, StatusCode)>,
    mutations: Vec<(&'static str, Vec<u8>)>,
    evidence_fault: Option<EvidenceFault>,
}

#[derive(Clone)]
enum EvidenceFault {
    EmptyReadlink(&'static [u8]),
    ProcRead(Result<Vec<u8>, StatusCode>),
    SourceStatus(StatusCode),
}

pub(in crate::operations) fn fixture() -> Peer {
    let mut entries = BTreeMap::new();
    for (path, mode, uid) in [
        (b"/".as_slice(), 0o40755, 0),
        (b"/home", 0o40755, 0),
        (HOME, 0o40755, 1000),
        (b"/dev", 0o40755, 0),
        (b"/dev/shm", 0o41777, 0),
        (SOURCE, 0o100600, 1000),
        (VOLUME_LINK, 0o120777, 1000),
    ] {
        let mut attributes = attrs(mode, uid);
        if path == SOURCE {
            attributes.size = Some(7);
        }
        entries.insert(path.into(), attributes);
    }
    Peer(Arc::new(Mutex::new(State {
        mounts: [ROOT, SHM].concat(),
        mount_reads: 0,
        entries,
        target: TARGET,
        setup: None,
        mutations: Vec::new(),
        evidence_fault: None,
    })))
}

pub(in crate::operations) fn exec_reply() -> ExecReply {
    ExecReply::success(
        [
            b"tfm-trash-v1\0/home/u\0\0mnt:[42]\0user:[43]\0+0000\0".as_slice(),
            STATUS,
            b"\0",
            ROOT,
            SHM,
            b"\0",
        ]
        .concat(),
    )
}

pub(in crate::operations) async fn connect_fixture() -> (
    Session,
    russh::server::RunningSession<test_sftp::Peer<Peer>>,
) {
    test_sftp::connect_with_exec(fixture(), exec_reply()).await
}

fn attrs(mode: u32, uid: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        uid: Some(uid),
        gid: Some(uid),
        ..Default::default()
    }
}

impl Peer {
    pub(in crate::operations) fn fail_proc_reads(&self, status: StatusCode) {
        self.0.lock().unwrap().evidence_fault = Some(EvidenceFault::ProcRead(Err(status)));
    }

    pub(in crate::operations) fn mount_reads(&self) -> usize {
        self.0.lock().unwrap().mount_reads
    }

    pub(in crate::operations) fn with_setup(
        self,
        mkdir_status: StatusCode,
        metadata_open_status: StatusCode,
    ) -> Self {
        assert_ne!(metadata_open_status, StatusCode::Ok);
        self.0.lock().unwrap().setup = Some((mkdir_status, metadata_open_status));
        self
    }

    pub(in crate::operations) fn mutation_requests(&self) -> Vec<(&'static str, Vec<u8>)> {
        self.0.lock().unwrap().mutations.clone()
    }

    pub(in crate::operations) fn file(&self, path: &[u8], size: u64) {
        let mut attributes = attrs(0o100600, 1000);
        attributes.size = Some(size);
        self.0
            .lock()
            .unwrap()
            .entries
            .insert(path.into(), attributes);
    }

    pub(in crate::operations) fn setup(&self, store: &Store) {
        let mut state = self.0.lock().unwrap();
        for path in &store.missing {
            state
                .entries
                .insert(path.as_bytes().to_vec(), attrs(0o40700, 1000));
        }
    }
}

impl Handler for Peer {
    type Error = StatusReply;
    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected Trash qualification request")
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let state = self.0.lock().unwrap();
        if let Some(EvidenceFault::EmptyReadlink(name)) = state.evidence_fault
            && name == path.as_bytes()
        {
            return Ok(Name {
                id,
                files: Vec::new(),
            });
        }
        let target = match path.as_bytes() {
            b"/proc/self/ns/mnt" => b"mnt:[42]".as_slice(),
            b"/proc/self/ns/user" => b"user:[43]",
            VOLUME_LINK => state.target,
            _ => panic!("unexpected READLINK"),
        };
        Ok(Name {
            id,
            files: vec![File::dummy(target)],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        if flags.bits() != OpenFlags::READ.bits() {
            assert_eq!(
                flags.bits(),
                (OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).bits()
            );
            return Err(self.0.lock().unwrap().reject_metadata(path.as_bytes()));
        }
        assert!(matches!(
            path.as_bytes(),
            b"/proc/self/status" | b"/proc/self/mountinfo"
        ));
        if path.as_bytes() == b"/proc/self/mountinfo" {
            self.0.lock().unwrap().mount_reads += 1;
        }
        Ok(Handle {
            id,
            handle: path.as_bytes().into(),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        length: u32,
    ) -> Result<Data, Self::Error> {
        let state = self.0.lock().unwrap();
        if let Some(EvidenceFault::ProcRead(result)) = &state.evidence_fault {
            return Ok(Data {
                id,
                data: result.clone()?,
            });
        }
        let bytes = match handle.as_bytes() {
            b"/proc/self/status" => STATUS,
            b"/proc/self/mountinfo" => &state.mounts,
            _ => panic!("unexpected READ handle"),
        };
        let offset = offset as usize;
        if offset == bytes.len() {
            return Err(StatusCode::Eof.into());
        }
        let end = (offset + length as usize).min(bytes.len());
        Ok(Data {
            id,
            data: bytes[offset..end].to_vec(),
        })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let state = self.0.lock().unwrap();
        if let Some(EvidenceFault::SourceStatus(status)) = state.evidence_fault
            && path.as_bytes() == SOURCE
        {
            return Err(status.into());
        }
        let attrs = state
            .entries
            .get(path.as_bytes())
            .ok_or(StatusCode::NoSuchFile)?
            .clone();
        Ok(Attrs { id, attrs })
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attributes: FileAttributes,
    ) -> Result<Status, Self::Error> {
        assert_eq!(attributes.permissions, Some(0o700));
        self.0.lock().unwrap().mkdir(id, path.as_bytes())
    }
}

impl State {
    fn mkdir(&mut self, id: u32, path: &[u8]) -> Result<Status, StatusReply> {
        let (status, _) = self.setup.expect("unexpected Trash qualification MKDIR");
        assert!(path.starts_with(b"/home/u/.local"));
        self.mutations.push(("mkdir", path.to_vec()));
        if matches!(status, StatusCode::Ok | StatusCode::ConnectionLost) {
            assert!(
                self.entries
                    .insert(path.into(), attrs(0o40700, 1000))
                    .is_none()
            );
        }
        if status == StatusCode::Ok {
            Ok(Status {
                id,
                status_code: status,
                error_message: String::new(),
                language_tag: String::new(),
            })
        } else {
            Err(status.into())
        }
    }

    fn reject_metadata(&mut self, path: &[u8]) -> StatusReply {
        let (_, status) = self
            .setup
            .expect("unexpected Trash qualification write OPEN");
        assert!(path.starts_with(b"/home/u/.local/share/Trash/info/"));
        assert!(path.ends_with(b".trashinfo"));
        self.mutations.push(("metadata open", path.to_vec()));
        status.into()
    }
}
