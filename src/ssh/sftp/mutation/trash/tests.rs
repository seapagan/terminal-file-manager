use super::*;
use russh_sftp::{
    protocol::{Attrs, Data, File, Handle, Name, Status},
    server,
};
use std::sync::{Arc, Mutex};

const SOURCE: &[u8] = b"/home/source-\xff";
const PAYLOAD: &[u8] = b"/trash/files/stem";
const INFO: &[u8] = b"/trash/info/stem.trashinfo";
const TARGET: &[u8] = b"../missing-\xfe";
const CONTENT: &[u8] = b"[Trash Info]\nPath=/home/source-%FF\nDeletionDate=2026-12-13T12:00:00\n";
const UID: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    InfoOccupied,
    PayloadOccupied,
    ForeignRoot,
    PlacementChanged,
    CancelAfterPlacement,
    DeniedOpen,
    DeniedWrite,
    DeniedWriteLostClose,
    LostOpen,
    LostWrite,
    LostClose,
    WrongBytes,
    ForeignMetadataOwner,
    ChangedMetadataAttrs,
    ChangedInfoParent,
    DeniedRename,
    DeniedRenameSourceChanged,
    LatePayloadCollision,
    DeniedRenamePayloadInaccessible,
    LostRename,
    DeniedRemove,
    LostRemove,
    DeniedMovedRead,
    WrongMovedAttributes,
    WrongMovedLink,
}

#[derive(Clone)]
struct State {
    fault: Fault,
    metadata: Option<Vec<u8>>,
    moved: bool,
    commands: Vec<&'static str>,
}

#[derive(Clone)]
struct Peer(Arc<Mutex<State>>);

impl server::Handler for Peer {
    type Error = server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected SFTP request");
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let state = self.0.lock().unwrap();
        let attrs = match path.as_bytes() {
            b"/" | b"/home" => attrs(0o40755, UID, 0),
            b"/trash" | b"/trash/files" | b"/trash/info" => private_dir(&state, path.as_bytes()),
            SOURCE => source_stat(&state)?,
            PAYLOAD => payload_stat(&state)?,
            INFO => info_stat(&state)?,
            _ => panic!("unexpected LSTAT of {path:?}"),
        };
        Ok(Attrs { id, attrs })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let state = self.0.lock().unwrap();
        assert_eq!(path.as_bytes(), if state.moved { PAYLOAD } else { SOURCE });
        let target = if state.moved && state.fault == Fault::WrongMovedLink {
            b"wrong".as_slice()
        } else {
            TARGET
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
        requested: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(path.as_bytes(), INFO);
        let handle: &[u8] = if flags.bits() == OpenFlags::READ.bits() {
            assert!(state.metadata.is_some());
            state.commands.push("read-open");
            b"reader"
        } else {
            assert_eq!(
                flags.bits(),
                (OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).bits()
            );
            assert_eq!(requested.permissions, Some(0o600));
            state.commands.push("exclusive-open");
            if state.fault == Fault::DeniedOpen {
                return Err(StatusCode::PermissionDenied.into());
            }
            assert!(state.metadata.replace(Vec::new()).is_none());
            if state.fault == Fault::LostOpen {
                return Err(StatusCode::ConnectionLost.into());
            }
            b"writer"
        };
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(handle.as_bytes(), b"writer");
        assert_eq!(offset, 0);
        assert_eq!(bytes, CONTENT);
        state.commands.push("write");
        if matches!(
            state.fault,
            Fault::DeniedWrite | Fault::DeniedWriteLostClose
        ) {
            return Err(StatusCode::PermissionDenied.into());
        }
        state.metadata = Some(bytes);
        if state.fault == Fault::LostWrite {
            return Err(StatusCode::ConnectionLost.into());
        }
        Ok(success(id))
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        assert!(matches!(handle.as_bytes(), b"reader" | b"writer"));
        Ok(Attrs {
            id,
            attrs: info_stat(&self.0.lock().unwrap())?,
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        if handle.as_bytes() == b"writer" {
            state.commands.push("writer-close");
            if matches!(state.fault, Fault::LostClose | Fault::DeniedWriteLostClose) {
                return Err(StatusCode::ConnectionLost.into());
            }
        }
        Ok(success(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(handle.as_bytes(), b"reader");
        assert_eq!(offset, 0);
        state.commands.push("read");
        if state.moved && state.fault == Fault::DeniedMovedRead {
            return Err(StatusCode::PermissionDenied.into());
        }
        let mut data = state.metadata.clone().unwrap();
        assert_eq!(len as usize, data.len());
        if state.fault == Fault::WrongBytes {
            data[0] = b'!';
        }
        Ok(Data { id, data })
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        payload: SftpString,
    ) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(source.as_bytes(), SOURCE);
        assert_eq!(payload.as_bytes(), PAYLOAD);
        assert_eq!(state.metadata.as_deref(), Some(CONTENT));
        assert_eq!(state.commands.last(), Some(&"read"));
        state.commands.push("rename");
        match state.fault {
            Fault::LatePayloadCollision => return Err(StatusCode::Failure.into()),
            Fault::DeniedRename
            | Fault::DeniedRenameSourceChanged
            | Fault::DeniedRenamePayloadInaccessible
            | Fault::DeniedRemove
            | Fault::LostRemove => {
                return Err(StatusCode::PermissionDenied.into());
            }
            _ => {}
        }
        state.moved = true;
        if state.fault == Fault::LostRename {
            return Err(StatusCode::ConnectionLost.into());
        }
        Ok(success(id))
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(path.as_bytes(), INFO);
        assert!(!state.moved);
        state.commands.push("remove");
        if state.fault == Fault::DeniedRemove {
            return Err(StatusCode::PermissionDenied.into());
        }
        let bytes = if state.fault == Fault::DeniedWrite {
            b"".as_slice()
        } else {
            CONTENT
        };
        assert_eq!(state.metadata.take().as_deref(), Some(bytes));
        if state.fault == Fault::LostRemove {
            return Err(StatusCode::ConnectionLost.into());
        }
        Ok(success(id))
    }
}

fn attrs(mode: u32, uid: u32, size: u64) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        uid: Some(uid),
        gid: Some(uid),
        size: Some(size),
        mtime: Some(1),
        ..Default::default()
    }
}

fn private_dir(state: &State, path: &[u8]) -> FileAttributes {
    match (path, state.fault) {
        (b"/trash", Fault::ForeignRoot) => attrs(0o40700, UID + 1, 0),
        (b"/trash/info", Fault::ChangedInfoParent) if state.metadata.is_some() => {
            attrs(0o120700, UID, 0)
        }
        _ => attrs(0o40700, UID, 0),
    }
}

fn source_stat(state: &State) -> Result<FileAttributes, StatusCode> {
    if state.moved {
        return Err(StatusCode::NoSuchFile);
    }
    let mut source = attrs(0o120777, UID, TARGET.len() as u64);
    if state.fault == Fault::DeniedRenameSourceChanged && state.commands.contains(&"rename") {
        source.mtime = Some(2);
    }
    Ok(source)
}

fn payload_stat(state: &State) -> Result<FileAttributes, StatusCode> {
    let late_collision =
        state.fault == Fault::LatePayloadCollision && state.commands.contains(&"rename");
    if state.moved || state.fault == Fault::PayloadOccupied || late_collision {
        let mut payload = attrs(0o120777, UID, TARGET.len() as u64);
        if state.fault == Fault::WrongMovedAttributes {
            payload.mtime = Some(2);
        }
        return Ok(payload);
    }
    if state.fault == Fault::DeniedRenamePayloadInaccessible && state.commands.contains(&"rename") {
        return Err(StatusCode::PermissionDenied);
    }
    Err(StatusCode::NoSuchFile)
}

fn info_stat(state: &State) -> Result<FileAttributes, StatusCode> {
    if state.fault == Fault::InfoOccupied {
        return Ok(attrs(0o100600, UID, 999));
    }
    let bytes = state.metadata.as_ref().ok_or(StatusCode::NoSuchFile)?;
    let mut metadata = attrs(0o100600, UID, bytes.len() as u64);
    match state.fault {
        Fault::ForeignMetadataOwner => metadata.uid = Some(UID + 1),
        Fault::ChangedMetadataAttrs if state.commands.contains(&"read") => {
            metadata.permissions = Some(0o100640);
        }
        _ => {}
    }
    Ok(metadata)
}

fn success(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

async fn run(fault: Fault) -> (Result<(), SftpTrashFailure>, State) {
    let shared = Arc::new(Mutex::new(State {
        fault,
        metadata: None,
        moved: false,
        commands: Vec::new(),
    }));
    let (client, stream) = tokio::io::duplex(4096);
    server::run(stream, Peer(shared.clone())).await;
    let sftp = RawSftpSession::new(client);
    sftp.init().await.unwrap();
    let stopping = AtomicBool::new(false);
    let mut pending = Pending {
        stopping: &stopping,
        stage_to_close: None,
        progress: WriterProgress::default(),
    };
    let mut progress = TransactionProgress::default();
    let expected = attrs(0o120777, UID, TARGET.len() as u64);
    let transaction = Trash::new(request(&expected)).unwrap();
    let result = transaction
        .execute(
            &sftp,
            Limits::default(),
            false,
            async |raw| verify_fixture_placement(raw, fault, &stopping).await,
            &mut pending,
            &mut progress,
        )
        .await;
    if let Some(writer) = pending.stage_to_close.take() {
        writer.finish(&sftp, &mut pending).await;
    }
    sftp.close_session().unwrap();
    let state = shared.lock().unwrap().clone();
    (
        result.map_err(|error| progress.failure(error, pending.progress)),
        state,
    )
}

async fn verify_fixture_placement(
    raw: &RawSftpSession,
    fault: Fault,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let root = raw.lstat(SftpString::from(b"/".as_slice())).await.unwrap();
    assert_eq!(root.attrs.file_type(), FileType::Dir);
    match fault {
        Fault::PlacementChanged => Err(io::Error::other("source and Trash devices differ")),
        Fault::CancelAfterPlacement => {
            stopping.store(true, Ordering::Relaxed);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn request(expected: &FileAttributes) -> SftpTrashRequest<'_> {
    SftpTrashRequest {
        source: SOURCE,
        expected,
        expected_link_target: Some(TARGET),
        payload: PAYLOAD,
        metadata: INFO,
        metadata_bytes: CONTENT,
        owner_uid: UID,
    }
}

#[tokio::test]
async fn invalid_trash_pair_fails_without_requesting_a_mutation_channel() {
    let wire = Peer(Arc::new(Mutex::new(State {
        fault: Fault::None,
        metadata: None,
        moved: false,
        commands: Vec::new(),
    })));
    let (session, server) = crate::ssh::test_sftp::connect(wire.clone()).await;
    let expected = attrs(0o120777, UID, TARGET.len() as u64);
    let mut malformed = request(&expected);
    malformed.metadata = b"/trash/info/different.trashinfo";
    let failure = session
        .trash_sftp_operation(malformed, async |_| panic!("placement was requested"), None)
        .await
        .unwrap_err();
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::InvalidInput));
    assert_eq!(failure.writer, SftpWriterState::Absent);
    assert!(!failure.metadata_may_remain);
    assert!(wire.0.lock().unwrap().commands.is_empty());
    crate::ssh::test_sftp::finish(session, server).await;
}

#[tokio::test]
async fn trash_preserves_broken_link_and_verifies_exact_metadata_before_and_after_rename() {
    let (result, state) = run(Fault::None).await;
    result.unwrap();
    assert!(state.moved);
    assert_eq!(state.metadata.as_deref(), Some(CONTENT));
    assert_eq!(
        state.commands,
        [
            "exclusive-open",
            "write",
            "writer-close",
            "read-open",
            "read",
            "rename",
            "read-open",
            "read",
        ]
    );
}

#[tokio::test]
async fn trash_refuses_occupied_pair_or_foreign_root_before_exclusive_open() {
    for fault in [
        Fault::InfoOccupied,
        Fault::PayloadOccupied,
        Fault::ForeignRoot,
        Fault::PlacementChanged,
    ] {
        let (result, state) = run(fault).await;
        let failure = result.unwrap_err();
        assert_eq!(failure.writer, SftpWriterState::Absent, "{fault:?}");
        assert!(!failure.metadata_may_remain);
        assert!(state.commands.is_empty());
    }
}

#[tokio::test]
async fn trash_cancellation_during_placement_keeps_both_paths_untouched() {
    let (result, state) = run(Fault::CancelAfterPlacement).await;
    let failure = result.unwrap_err();
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::Interrupted));
    assert_eq!(failure.writer, SftpWriterState::Absent);
    assert!(!state.moved);
    assert!(state.commands.is_empty());
}

#[test]
fn trash_rejects_mismatched_names_and_metadata_path_overlapping_source() {
    let expected = attrs(0o120777, UID, TARGET.len() as u64);
    for metadata in [
        b"/elsewhere/info/stem.trashinfo".as_slice(),
        b"/trash/info/other.trashinfo",
        b"/trash/information/stem.trashinfo",
    ] {
        assert!(
            Trash::new(SftpTrashRequest {
                metadata,
                ..request(&expected)
            })
            .is_err()
        );
    }
    assert!(
        Trash::new(SftpTrashRequest {
            source: INFO,
            ..request(&expected)
        })
        .is_err()
    );
}

#[path = "failures.rs"]
mod failures;
