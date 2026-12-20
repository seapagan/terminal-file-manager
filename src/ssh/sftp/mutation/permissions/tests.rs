use super::*;
use crate::ssh::test_sftp;
use russh_sftp::{
    de,
    protocol::{Attrs, ExtendedReply, File, Handle, Name, Status, Version},
    server::{Handler, StatusReply},
};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const TARGET: &[u8] = b"/home/item-\xff";
const WIN32_TARGET: &[u8] = b"/home/item";
const RAW_LINK: &[u8] = b"../dangling-\xfe";

mod boundaries;

#[derive(Clone)]
struct Peer {
    target: &'static [u8],
    actual: Arc<Mutex<FileAttributes>>,
    open_error: Option<StatusCode>,
    requests: Arc<Mutex<Vec<&'static str>>>,
    extension: Option<&'static str>,
    reject: Option<(&'static str, StatusCode)>,
    observation: Observation,
    reached: Arc<tokio::sync::Notify>,
}

#[derive(Clone, Copy, Default)]
enum Observation {
    #[default]
    Stable,
    StaleMode,
    ChangedHandle,
    Win32HandleMode,
    ChangedLink,
    RetargetedLink,
    ChangedParent,
    ChangedOwner,
    WithheldReply,
    WithheldReadback,
    UnexpectedReply,
}

impl Handler for Peer {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected permission request");
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if let Some(revision) = self.extension {
            version.extensions.insert(LSETSTAT.into(), revision.into());
        }
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        if path.as_bytes() == self.target
            && matches!(self.observation, Observation::WithheldReadback)
            && self.sent_mutation()
        {
            self.reached.notify_one();
            return std::future::pending().await;
        }
        let attrs = match path.as_bytes() {
            b"/" | b"/home" => FileAttributes {
                permissions: Some(
                    if path.as_bytes() == b"/home"
                        && matches!(self.observation, Observation::ChangedParent)
                        && self.sent_mutation()
                    {
                        0o120777
                    } else {
                        0o40755
                    },
                ),
                ..Default::default()
            },
            path if path == self.target => self.actual.lock().unwrap().clone(),
            _ => panic!("unexpected permission operand"),
        };
        Ok(Attrs { id, attrs })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        assert_eq!(path.as_bytes(), self.target);
        let changed = matches!(self.observation, Observation::ChangedLink)
            || matches!(self.observation, Observation::RetargetedLink) && self.sent_mutation();
        self.requests.lock().unwrap().push("readlink");
        Ok(Name {
            id,
            files: vec![File::dummy(if changed {
                b"../dangling-\xfd"
            } else {
                RAW_LINK
            })],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        assert_eq!(path.as_bytes(), self.target);
        assert_eq!(flags.bits(), OpenFlags::READ.bits());
        self.requests.lock().unwrap().push("open");
        if let Some(error) = self.open_error {
            return Err(error.into());
        }
        Ok(Handle {
            id,
            handle: b"handle".as_slice().into(),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        assert_eq!(handle.as_bytes(), b"handle");
        if let Some(("fstat", status)) = self.reject {
            return Err(status.into());
        }
        let mut attrs = self.actual.lock().unwrap().clone();
        if matches!(self.observation, Observation::ChangedHandle) {
            attrs.uid = Some(123);
        }
        if matches!(self.observation, Observation::Win32HandleMode) {
            attrs.permissions = Some(0o100666);
        }
        Ok(Attrs { id, attrs })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), b"handle");
        self.requests.lock().unwrap().push("close");
        Ok(success(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        assert_eq!(handle.as_bytes(), b"handle");
        self.change(id, attrs, "handle").await
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        assert_eq!(path.as_bytes(), self.target);
        self.change(id, attrs, "path").await
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        assert_eq!(request, LSETSTAT);
        #[derive(Deserialize)]
        struct Request {
            path: SftpString,
            attrs: FileAttributes,
        }
        let request: Request = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(request.path.as_bytes(), self.target);
        let response = self.change(id, request.attrs, "nofollow").await?;
        Ok(
            if matches!(self.observation, Observation::UnexpectedReply) {
                Packet::ExtendedReply(ExtendedReply {
                    id,
                    data: Vec::new(),
                })
            } else {
                Packet::Status(response)
            },
        )
    }
}

impl Peer {
    fn new(mode: u32) -> Self {
        Self {
            target: TARGET,
            actual: Arc::new(Mutex::new(FileAttributes {
                permissions: Some(mode),
                ..Default::default()
            })),
            open_error: None,
            requests: Arc::default(),
            extension: None,
            reject: None,
            observation: Observation::Stable,
            reached: Arc::default(),
        }
    }

    fn sent_mutation(&self) -> bool {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| matches!(*request, "handle" | "path" | "nofollow"))
    }

    async fn change(
        &self,
        id: u32,
        attrs: FileAttributes,
        method: &'static str,
    ) -> Result<Status, StatusReply> {
        let permissions = attrs.permissions.unwrap();
        assert!(attrs.size.is_none() && attrs.uid.is_none() && attrs.gid.is_none());
        assert!(attrs.atime.is_none() && attrs.mtime.is_none());
        self.requests.lock().unwrap().push(method);
        if let Some((rejected, status)) = self.reject
            && method == rejected
        {
            return Err(status.into());
        }
        self.apply_mode(permissions);
        if matches!(self.observation, Observation::WithheldReply) {
            self.reached.notify_one();
            std::future::pending().await
        } else {
            Ok(success(id))
        }
    }

    fn apply_mode(&self, permissions: u32) {
        let mut actual = self.actual.lock().unwrap();
        if !matches!(self.observation, Observation::StaleMode) {
            actual.permissions = actual.permissions.map(|mode| mode & !0o7777 | permissions);
        }
        if matches!(self.observation, Observation::ChangedOwner) {
            actual.uid = Some(123);
        }
    }
}

fn success(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}

#[tokio::test]
async fn extension_free_chmod_restores_unreadable_files_and_supports_directories() {
    for (mode, deny_read, requests) in [
        (0o100600, false, &["open", "handle", "close"][..]),
        (0o100000, true, &["open", "path"][..]),
        (0o040000, true, &["path"][..]),
    ] {
        let expected = FileAttributes {
            permissions: Some(mode),
            ..Default::default()
        };
        let mut fixture = Peer::new(mode);
        fixture.open_error = deny_read.then_some(StatusCode::PermissionDenied);
        let (session, server) = test_sftp::connect(fixture.clone()).await;
        session
            .chmod_sftp_operation(TARGET, &expected, None, 0o750, None)
            .await
            .unwrap();

        assert_eq!(*fixture.requests.lock().unwrap(), requests);
        assert_eq!(
            fixture.actual.lock().unwrap().permissions,
            Some(mode & !0o7777 | 0o750)
        );
        test_sftp::finish(session, server).await;
    }
}

#[tokio::test]
async fn win32_read_handle_mode_does_not_block_guarded_chmod() {
    let mut fixture = Peer::new(0o100600);
    fixture.target = WIN32_TARGET;
    fixture.observation = Observation::Win32HandleMode;
    let expected = fixture.actual.lock().unwrap().clone();
    let (mut session, server) = test_sftp::connect(fixture.clone()).await;
    session.server_software = Arc::new(std::sync::OnceLock::from(Some(
        "OpenSSH_for_Windows_10.4".into(),
    )));
    session
        .chmod_sftp_operation(WIN32_TARGET, &expected, None, 0o400, None)
        .await
        .unwrap();
    assert_eq!(
        *fixture.requests.lock().unwrap(),
        ["open", "handle", "close"]
    );
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o100400));
    test_sftp::finish(session, server).await;
}

#[tokio::test]
async fn extension_free_chmod_refuses_symlinks_and_changed_paths() {
    for (approved, observed) in [(0o120777, 0o120777), (0o100644, 0o120777)] {
        let expected = FileAttributes {
            permissions: Some(approved),
            ..Default::default()
        };
        let fixture = Peer::new(observed);
        let (session, server) = test_sftp::connect(fixture.clone()).await;
        let target = SftpString::from(b"../target".as_slice());
        let failure = session
            .chmod_sftp_operation(
                TARGET,
                &expected,
                (approved == observed).then_some(&target),
                0o600,
                None,
            )
            .await
            .unwrap_err();

        assert!(matches!(failure, SftpMutation::Failed(_)));
        assert!(fixture.requests.lock().unwrap().is_empty());
        assert_eq!(fixture.actual.lock().unwrap().permissions, Some(observed));
        test_sftp::finish(session, server).await;
    }
}
