use super::super::*;
use russh_sftp::{
    de,
    protocol::{Attrs, Data, ExtendedReply, Handle, Status},
    server as wire,
};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
mod ssh;
mod state_ops;
pub(super) use ssh::{finish, start};

pub(crate) const SOURCE: &[u8] = b"/parent/source-\xff";
pub(crate) const FINAL: &[u8] = b"/parent/destination-\xfe";
pub(super) const WIN32_SOURCE: &[u8] = b"/parent/source";
pub(super) const WIN32_FINAL: &[u8] = b"/parent/destination";
pub(super) const SOURCE_HANDLE: &[u8] = b"src-\xff";
pub(super) const STAGE_HANDLE: &[u8] = b"stage-\xfe";
pub(super) const METADATA_HANDLE: &[u8] = b"metadata";
pub(crate) const CONTENT: &[u8] = b"remote payload";
pub(crate) const EMPTY_FILE: &[u8] = b"/parent/empty-file";

#[derive(Clone, Copy, Default)]
pub(crate) enum Fault {
    #[default]
    None,
    Truncated,
    Changed,
    ShortCopy,
    Corrupt,
    MetadataUnsupported,
    CopyRejected,
    CopyUnknown,
    SharedHandle,
    EmptyRead,
    OversizedRead,
    ReadDenied,
    SourceOpenDenied,
    SourceFstatDenied,
    StageOpenDenied,
    StageOpenLost,
    SourceCloseDenied,
    StageCloseDenied,
    StageCloseLost,
    WriteDenied,
    WriteLost,
    MetadataDenied,
    MetadataFailure,
    MetadataLost,
    MetadataIgnored,
    Win32MetadataSharing,
    ReopenedStageChanged,
    SyncDenied,
    SyncLost,
    StageFstatDenied,
    StageLookupDenied,
    StageChanged,
    SourceRereadDenied,
    StageRereadDenied,
    InitDenied,
    LimitsDenied,
    StageHandleMode,
    SourceHandleMode,
}

pub(crate) struct State {
    pub(super) revision: Option<&'static str>,
    pub(crate) fault: Fault,
    pub(super) size: u64,
    pub(super) stage: Option<SftpString>,
    pub(super) removed_stage: Option<SftpString>,
    pub(crate) published: bool,
    pub(crate) stage_close_error: Option<StatusCode>,
    pub(crate) stage_remove_error: Option<StatusCode>,
    pub(crate) lose_source_remove_reply: bool,
    pub(crate) source_removed: bool,
    pub(crate) bytes: Vec<u8>,
    pub(super) reads: Vec<(SftpHandle, u64, u32)>,
    pub(crate) writes: usize,
    pub(crate) copies: Vec<(u64, u64)>,
    pub(super) closes: Vec<SftpHandle>,
    pub(crate) opens: usize,
    pub(crate) subsystems: usize,
    pub(super) cancel_on_copy: Option<oneshot::Sender<()>>,
    pub(super) modified: bool,
    pub(super) metadata: FileAttributes,
    pub(super) packet_limit: Option<u64>,
    pub(super) read_limit: u64,
    pub(super) write_limit: u64,
    pub(super) stage_handle: &'static [u8],
    pub(super) advertise_sync: bool,
    pub(super) syncs: usize,
    pub(super) metadata_requests: usize,
    pub(super) cancel_after: Option<(Boundary, oneshot::Sender<()>)>,
    pub(super) stat_fault: Option<(&'static [u8], usize)>,
    pub(super) stats: Vec<SftpString>,
    pub(super) hold_init: Option<crate::ssh::test_sftp::Gate>,
    pub(super) hold_source_close: Option<oneshot::Receiver<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Boundary {
    Read,
    SourceFstat,
    SourceLookup,
    Write,
    SourceClose,
    StageLookup,
}

impl Default for State {
    fn default() -> Self {
        Self {
            revision: Some("1"),
            fault: Fault::None,
            size: CONTENT.len() as u64,
            stage: None,
            removed_stage: None,
            published: false,
            stage_close_error: None,
            stage_remove_error: None,
            lose_source_remove_reply: false,
            source_removed: false,
            bytes: Vec::new(),
            reads: Vec::new(),
            writes: 0,
            copies: Vec::new(),
            closes: Vec::new(),
            opens: 0,
            subsystems: 0,
            cancel_on_copy: None,
            modified: false,
            packet_limit: None,
            read_limit: 0,
            write_limit: 0,
            stage_handle: STAGE_HANDLE,
            advertise_sync: false,
            syncs: 0,
            metadata_requests: 0,
            cancel_after: None,
            stat_fault: None,
            stats: Vec::new(),
            hold_init: None,
            hold_source_close: None,
            metadata: FileAttributes {
                permissions: Some(0o100600),
                ..Default::default()
            },
        }
    }
}

pub(crate) fn source_attrs(size: u64) -> FileAttributes {
    FileAttributes {
        size: Some(size),
        permissions: Some(0o100640),
        atime: Some(5),
        mtime: Some(7),
        ..Default::default()
    }
}

#[derive(Clone)]
struct Wire(Arc<Mutex<State>>);

pub(crate) fn adapter_peer(
    state: State,
) -> (
    impl wire::Handler + Clone + Send + 'static,
    Arc<Mutex<State>>,
) {
    let state = Arc::new(Mutex::new(state));
    (Wire(Arc::clone(&state)), state)
}

impl wire::Handler for Wire {
    type Error = wire::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected SFTP request")
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let gate = self.0.lock().unwrap().hold_init.take();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        let mut version = Version::new();
        let state = self.0.lock().unwrap();
        if matches!(state.fault, Fault::InitDenied) {
            return Err(StatusCode::PermissionDenied.into());
        }
        if state.packet_limit.is_some() || matches!(state.fault, Fault::LimitsDenied) {
            version
                .extensions
                .insert(extensions::LIMITS.into(), "1".into());
        }
        if state.advertise_sync {
            version
                .extensions
                .insert(extensions::FSYNC.into(), "1".into());
        }
        if let Some(revision) = state.revision {
            version.extensions.insert(COPY_DATA.into(), revision.into());
        }
        if state.stage_remove_error.is_some() {
            version
                .extensions
                .insert(extensions::HARDLINK.into(), "1".into());
        }
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let mut state = self.0.lock().unwrap();
        if state.record_stat(&path) {
            return Err(StatusCode::PermissionDenied.into());
        }
        match path.as_bytes() {
            b"/" | b"/parent" => Ok(Attrs {
                id,
                attrs: FileAttributes {
                    permissions: Some(0o40755),
                    ..Default::default()
                },
            }),
            SOURCE | WIN32_SOURCE if !state.source_removed => {
                state.cancel_at(Boundary::SourceLookup);
                Ok(state.attributes(id, true))
            }
            EMPTY_FILE if state.published => Ok(state.attributes(id, false)),
            SOURCE | WIN32_SOURCE | FINAL | WIN32_FINAL | EMPTY_FILE => {
                Err(StatusCode::NoSuchFile.into())
            }
            _ if state.stage.as_ref() == Some(&path) => state.stage_lookup(id),
            _ => panic!("unexpected LSTAT path: {path:?}"),
        }
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        destination: SftpString,
    ) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(destination.as_bytes(), EMPTY_FILE);
        assert_eq!(state.stage.take(), Some(source));
        assert!(!std::mem::replace(&mut state.published, true));
        Ok(ok(id))
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        if path.as_bytes() == SOURCE && state.lose_source_remove_reply {
            assert!(!std::mem::replace(&mut state.source_removed, true));
            return Err(StatusCode::ConnectionLost.into());
        }
        if let Some(error) = state.stage_remove_error {
            assert_eq!(state.stage.as_ref(), Some(&path));
            // Refuse a later exclusive OPEN without disturbing the retained stage.
            state.fault = Fault::StageOpenDenied;
            return Err(error.into());
        }
        assert_eq!(state.stage.take().as_ref(), Some(&path));
        assert!(state.removed_stage.replace(path).is_none());
        assert!(
            state
                .closes
                .iter()
                .any(|handle| handle.as_bytes() == state.stage_handle)
        );
        assert!(!state.published);
        Ok(ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut state = self.0.lock().unwrap();
        state.opens += 1;
        if flags.bits() == OpenFlags::WRITE.bits() {
            assert!(attrs.is_empty());
            assert_eq!(state.stage.as_ref(), Some(&path));
            assert!(
                state
                    .closes
                    .iter()
                    .any(|handle| handle.as_bytes() == state.stage_handle)
            );
            return Ok(Handle {
                id,
                handle: METADATA_HANDLE.into(),
            });
        }
        let handle = if flags.bits() == OpenFlags::READ.bits() {
            state.open_reader(&path)?
        } else {
            assert_eq!(
                (flags - OpenFlags::READ).bits(),
                (OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE).bits()
            );
            assert_eq!(attrs.permissions, Some(0o600));
            assert!(path.as_bytes().starts_with(b"/parent/.tfm-stage-"));
            if matches!(state.fault, Fault::StageOpenDenied) {
                return Err(StatusCode::PermissionDenied.into());
            }
            assert!(state.stage.replace(path).is_none());
            if matches!(state.fault, Fault::StageOpenLost) {
                return Err(StatusCode::ConnectionLost.into());
            }
            if matches!(state.fault, Fault::SharedHandle) {
                SOURCE_HANDLE
            } else {
                state.stage_handle
            }
        };
        Ok(Handle {
            id,
            handle: handle.into(),
        })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        let source = handle.as_bytes() == SOURCE_HANDLE;
        let (fault, hold) = {
            let mut state = self.0.lock().unwrap();
            state.closes.push(handle);
            if !source && let Some(error) = state.stage_close_error {
                state.fault = Fault::StageOpenDenied;
                return Err(error.into());
            }
            if source {
                state.cancel_at(Boundary::SourceClose);
            }
            (
                state.fault,
                source.then(|| state.hold_source_close.take()).flatten(),
            )
        };
        if let Some(hold) = hold {
            let _ = hold.await;
        }
        match (source, fault) {
            (true, Fault::SourceCloseDenied) | (false, Fault::StageCloseDenied) => {
                Err(StatusCode::PermissionDenied.into())
            }
            (false, Fault::StageCloseLost) => Err(StatusCode::ConnectionLost.into()),
            _ => Ok(ok(id)),
        }
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let mut state = self.0.lock().unwrap();
        let source = handle.as_bytes() == SOURCE_HANDLE;
        let reopened = handle.as_bytes() == METADATA_HANDLE;
        assert!(source || reopened || handle.as_bytes() == state.stage_handle);
        if source {
            state.cancel_at(Boundary::SourceFstat);
            if matches!(state.fault, Fault::SourceFstatDenied) {
                return Err(StatusCode::PermissionDenied.into());
            }
        } else if matches!(state.fault, Fault::StageFstatDenied) {
            return Err(StatusCode::PermissionDenied.into());
        }
        Ok(state.handle_attributes(id, source, reopened))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        let reopened = handle.as_bytes() == METADATA_HANDLE;
        assert!(reopened || handle.as_bytes() == state.stage_handle);
        state.metadata_requests += 1;
        if !reopened && matches!(state.fault, Fault::Win32MetadataSharing) {
            return Err(StatusCode::Failure.into());
        }
        match state.fault {
            Fault::MetadataUnsupported => return Err(StatusCode::OpUnsupported.into()),
            Fault::MetadataDenied => return Err(StatusCode::PermissionDenied.into()),
            Fault::MetadataFailure => return Err(StatusCode::Failure.into()),
            Fault::MetadataLost => return Err(StatusCode::ConnectionLost.into()),
            Fault::MetadataIgnored => return Ok(ok(id)),
            _ => {}
        }
        let metadata = &mut state.metadata;
        metadata.size = attrs.size.or(metadata.size);
        metadata.uid = attrs.uid.or(metadata.uid);
        metadata.user = attrs.user.or(metadata.user.take());
        metadata.gid = attrs.gid.or(metadata.gid);
        metadata.group = attrs.group.or(metadata.group.take());
        metadata.permissions = attrs
            .permissions
            .map(|mode| 0o100000 | mode)
            .or(metadata.permissions);
        metadata.atime = attrs.atime.or(metadata.atime);
        metadata.mtime = attrs.mtime.or(metadata.mtime);
        Ok(ok(id))
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let mut state = self.0.lock().unwrap();
        state.reads.push((handle.clone(), offset, len));
        state.cancel_at(Boundary::Read);
        state.read_payload(id, &handle, offset as usize, len)
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(handle.as_bytes(), state.stage_handle);
        state.writes += 1;
        assert_eq!(offset, state.bytes.len() as u64);
        if matches!(state.fault, Fault::WriteDenied) {
            return Err(StatusCode::PermissionDenied.into());
        }
        state.bytes.extend(bytes);
        state.cancel_at(Boundary::Write);
        if matches!(state.fault, Fault::Changed) {
            state.modified = true;
        }
        if matches!(state.fault, Fault::WriteLost) {
            return Err(StatusCode::ConnectionLost.into());
        }
        Ok(ok(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        extension: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        match extension.as_str() {
            extensions::LIMITS => return self.0.lock().unwrap().limits(id, &data),
            extensions::FSYNC => return self.0.lock().unwrap().sync(id, data),
            extensions::HARDLINK => {
                let link =
                    de::from_bytes::<extensions::HardlinkExtension>(&mut data.into()).unwrap();
                let mut state = self.0.lock().unwrap();
                assert!(state.stage_remove_error.is_some());
                assert_eq!(state.stage.as_ref(), Some(&link.oldpath));
                assert_eq!(link.newpath.as_bytes(), EMPTY_FILE);
                assert!(!std::mem::replace(&mut state.published, true));
                return Ok(ok(id).into());
            }
            _ => assert_eq!(extension, COPY_DATA),
        }
        let request = de::from_bytes::<CopyRequest>(&mut data.into()).unwrap();
        let mut state = self.0.lock().unwrap();
        assert_eq!(request.source.as_bytes(), SOURCE_HANDLE);
        assert_eq!(request.stage.as_bytes(), state.stage_handle);
        assert_eq!(request.source_offset, request.stage_offset);
        assert_ne!(request.length, 0);
        state.copies.push((request.source_offset, request.length));
        if matches!(state.fault, Fault::CopyRejected) {
            return Err(StatusCode::OpUnsupported.into());
        }
        state.apply_copy(request.length);
        if let Some(cancel) = state.cancel_on_copy.take() {
            cancel.send(()).unwrap();
        }
        if matches!(state.fault, Fault::CopyUnknown) {
            return Ok(ExtendedReply {
                id,
                data: Vec::new(),
            }
            .into());
        }
        Ok(ok(id).into())
    }
}

#[derive(Deserialize)]
struct CopyRequest {
    source: SftpHandle,
    source_offset: u64,
    length: u64,
    stage: SftpHandle,
    stage_offset: u64,
}

fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
