use super::*;
use russh_sftp::{
    de,
    extensions::PosixRenameExtension,
    protocol::{Attrs, File, Name, Packet, Status},
    server,
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, atomic::AtomicUsize},
};

const SOURCE: &[u8] = b"/from/item-\xff";
const DESTINATION: &[u8] = b"/to/item-\xfe";
const TARGET: &[u8] = b"../broken-\xfd";

type Stat = Result<FileAttributes, StatusCode>;

#[derive(Debug)]
enum Step {
    Stat(&'static [u8], Stat),
    ReadLink(&'static [u8]),
    Rename { posix: bool, status: StatusCode },
    Cancel,
}

#[derive(Clone)]
struct Peer {
    steps: Arc<Mutex<VecDeque<Step>>>,
    stopping: Arc<AtomicBool>,
    destination: SftpString,
    advertise_posix: bool,
    subsystems: Arc<AtomicUsize>,
}

impl Peer {
    fn step(&self) -> Step {
        let mut steps = self.steps.lock().unwrap();
        let step = steps.pop_front().expect("unexpected request");
        if matches!(steps.front(), Some(Step::Cancel)) {
            steps.pop_front();
            self.stopping.store(true, Ordering::Relaxed);
        }
        step
    }

    fn rename(
        &self,
        id: u32,
        source: SftpString,
        destination: SftpString,
        posix: bool,
    ) -> Result<Status, server::StatusReply> {
        assert_eq!(source.as_bytes(), SOURCE);
        assert_eq!(destination, self.destination);
        let Step::Rename {
            posix: expected,
            status,
        } = self.step()
        else {
            panic!("rename did not immediately follow its destination guard");
        };
        assert_eq!(posix, expected);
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
}

impl server::Handler for Peer {
    type Error = server::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected SFTP request")
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        self.subsystems.fetch_add(1, Ordering::Relaxed);
        let mut version = Version::new();
        if self.advertise_posix {
            version
                .extensions
                .insert(extensions::POSIX_RENAME.into(), "1".into());
        }
        version
            .extensions
            .insert(extensions::HARDLINK.into(), "1".into());
        Ok(version)
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let Step::Stat(expected, attrs) = self.step() else {
            panic!("unexpected LSTAT of {path:?}");
        };
        assert_eq!(path.as_bytes(), expected);
        Ok(Attrs { id, attrs: attrs? })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let Step::ReadLink(target) = self.step() else {
            panic!("unexpected READLINK");
        };
        assert_eq!(path.as_bytes(), SOURCE);
        Ok(Name {
            id,
            files: vec![File::dummy(target)],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        source: SftpString,
        destination: SftpString,
    ) -> Result<Status, Self::Error> {
        Peer::rename(self, id, source, destination, false)
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        assert_eq!(request, extensions::POSIX_RENAME);
        let operands: PosixRenameExtension = de::from_bytes(&mut data.into()).unwrap();
        Peer::rename(self, id, operands.oldpath, operands.newpath, true).map(Packet::Status)
    }
}

fn attrs(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        size: Some(23),
        mtime: Some(12),
        uid: Some(10),
        gid: Some(11),
        ..FileAttributes::default()
    }
}

fn parent_stats() -> [Step; 4] {
    [b"/".as_slice(), b"/from", b"/", b"/to"].map(|path| Step::Stat(path, Ok(attrs(0o40755))))
}

fn guard(rename: &Rename<'_>, destination: Stat) -> Vec<Step> {
    let mut steps = Vec::from(parent_stats());
    steps.push(Step::Stat(SOURCE, Ok(rename.expected.clone())));
    if rename.expected_link_target.is_some() {
        steps.push(Step::ReadLink(TARGET));
    }
    steps.push(Step::Stat(DESTINATION, destination));
    steps
}

async fn run(
    rename: Rename<'_>,
    steps: impl IntoIterator<Item = Step>,
    stopping: bool,
    advertise_posix: bool,
) -> Result<(), SftpMutation> {
    let peer = Peer {
        steps: Arc::new(Mutex::new(steps.into_iter().collect())),
        stopping: Arc::new(AtomicBool::new(stopping)),
        destination: rename.destination.clone(),
        advertise_posix,
        subsystems: Arc::default(),
    };
    let (client, stream) = tokio::io::duplex(4096);
    server::run(stream, peer.clone()).await;
    let sftp = RawSftpSession::new(client);
    let version = sftp.init().await.unwrap();
    let mut pending = Pending {
        stopping: &peer.stopping,
        stage_to_close: None,
        progress: WriterProgress::default(),
    };
    let result = rename.execute(&sftp, &version, &mut pending).await;
    if let Err(SftpMutation::OutcomeUnknown { operation, .. }) = &result {
        assert_eq!(pending.progress.receipt.unresolved(), Some(*operation));
    } else {
        assert_eq!(pending.progress.receipt.unresolved(), None);
    }
    sftp.close_session().unwrap();
    assert!(
        peer.steps.lock().unwrap().is_empty(),
        "missing expected requests"
    );
    result
}

fn assert_failed(result: Result<(), SftpMutation>, kind: io::ErrorKind) {
    assert!(
        matches!(&result, Err(SftpMutation::Failed(error)) if error.kind() == kind),
        "{result:?}"
    );
}

#[tokio::test]
async fn absent_name_uses_standard_rename_for_file_directory_and_raw_broken_link() {
    for (mode, target) in [(0o100644, None), (0o40755, None), (0o120777, Some(TARGET))] {
        let expected = attrs(mode);
        let rename = Rename::new(SOURCE, &expected, target, DESTINATION, None).unwrap();
        let steps = parent_stats()
            .into_iter()
            .chain(guard(&rename, Err(StatusCode::NoSuchFile)))
            .chain([Step::Rename {
                posix: false,
                status: StatusCode::Ok,
            }]);
        run(rename, steps, false, true).await.unwrap();
    }
}

#[tokio::test]
async fn replacement_uses_advertised_posix_rename_or_checked_standard() {
    let original = attrs(0o100600);
    let expected = attrs(0o120777);
    for posix in [true, false] {
        let rename = Rename::new(
            SOURCE,
            &expected,
            Some(TARGET),
            DESTINATION,
            Some(&original),
        )
        .unwrap();
        let steps = parent_stats()
            .into_iter()
            .chain(guard(&rename, Ok(original.clone())))
            .chain([Step::Rename {
                posix,
                status: StatusCode::Ok,
            }]);
        run(rename, steps, false, posix).await.unwrap();
    }
}

#[tokio::test]
async fn unsupported_posix_rename_requires_fresh_guards_before_standard_fallback() {
    let expected = attrs(0o100644);
    let previous = attrs(0o120777);
    for destination_changed in [false, true] {
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, Some(&previous)).unwrap();
        let initial = guard(&rename, Ok(previous.clone()));
        let mut actual = previous.clone();
        if destination_changed {
            actual.mtime = Some(99);
        }
        let standard = (!destination_changed).then_some(Step::Rename {
            posix: false,
            status: StatusCode::Ok,
        });
        let steps = parent_stats()
            .into_iter()
            .chain(initial)
            .chain([Step::Rename {
                posix: true,
                status: StatusCode::OpUnsupported,
            }])
            .chain(guard(&rename, Ok(actual)))
            .chain(standard);
        let result = run(rename, steps, false, true).await;
        if destination_changed {
            assert_failed(result, io::ErrorKind::InvalidInput);
        } else {
            result.unwrap();
        }
    }
}

#[tokio::test]
async fn occupied_or_unreadable_destination_blocks_new_name() {
    let expected = attrs(0o100644);
    for (observed, kind) in [
        (Ok(attrs(0o120777)), io::ErrorKind::AlreadyExists),
        (
            Err(StatusCode::PermissionDenied),
            io::ErrorKind::PermissionDenied,
        ),
    ] {
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
        let steps = parent_stats().into_iter().chain(guard(&rename, observed));
        assert_failed(run(rename, steps, false, true).await, kind);
    }
}

#[tokio::test]
async fn parent_substitution_is_refused_on_both_sides() {
    let expected = attrs(0o100644);
    for parent_index in [1, 3] {
        let mut recheck = Vec::from(parent_stats());
        let [_, source, _, destination] = [b"/".as_slice(), b"/from", b"/", b"/to"];
        let parent = if parent_index == 1 {
            source
        } else {
            destination
        };
        recheck[parent_index] = Step::Stat(parent, Ok(attrs(0o120777)));
        recheck.truncate(parent_index + 1);
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
        let steps = parent_stats().into_iter().chain(recheck);
        assert_failed(
            run(rename, steps, false, true).await,
            io::ErrorKind::InvalidInput,
        );
    }
}

#[tokio::test]
async fn vanished_or_changed_source_and_retargeted_link_block_rename() {
    let expected = attrs(0o120777);
    for (source, link) in [
        (Err(StatusCode::NoSuchFile), None),
        (Ok(attrs(0o100644)), None),
        (Ok(expected.clone()), Some(Step::ReadLink(b"../changed"))),
    ] {
        let rename = Rename::new(SOURCE, &expected, Some(TARGET), DESTINATION, None).unwrap();
        let steps = parent_stats()
            .into_iter()
            .chain(parent_stats())
            .chain([Step::Stat(SOURCE, source)])
            .chain(link);
        assert_failed(
            run(rename, steps, false, true).await,
            io::ErrorKind::InvalidInput,
        );
    }
}

#[tokio::test]
async fn generic_standard_refusal_checks_collision_without_resubmitting() {
    let expected = attrs(0o100644);
    for (observation, kind) in [
        (Ok(attrs(0o100600)), io::ErrorKind::AlreadyExists),
        (Err(StatusCode::NoSuchFile), io::ErrorKind::Other),
        (Err(StatusCode::PermissionDenied), io::ErrorKind::Other),
    ] {
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
        let steps = parent_stats()
            .into_iter()
            .chain(guard(&rename, Err(StatusCode::NoSuchFile)))
            .chain([
                Step::Rename {
                    posix: false,
                    status: StatusCode::Failure,
                },
                Step::Stat(DESTINATION, observation),
            ]);
        assert_failed(run(rename, steps, false, true).await, kind);
    }
}

#[tokio::test]
async fn server_refusal_or_lost_reply_never_retries_either_mutation() {
    let expected = attrs(0o100644);
    for posix in [false, true] {
        for status in [StatusCode::PermissionDenied, StatusCode::ConnectionLost] {
            let rename = Rename::new(
                SOURCE,
                &expected,
                None,
                DESTINATION,
                posix.then_some(&expected),
            )
            .unwrap();
            let previous = if posix {
                Ok(expected.clone())
            } else {
                Err(StatusCode::NoSuchFile)
            };
            let steps = parent_stats()
                .into_iter()
                .chain(guard(&rename, previous))
                .chain([Step::Rename { posix, status }]);
            let result = run(rename, steps, false, true).await;
            if status == StatusCode::ConnectionLost {
                let name = if posix {
                    SftpRequest::PosixRename
                } else {
                    SftpRequest::Rename
                };
                assert!(
                    matches!(result, Err(SftpMutation::OutcomeUnknown { operation, error })
                    if operation == name && error.kind() == io::ErrorKind::BrokenPipe)
                );
            } else {
                assert_failed(result, io::ErrorKind::PermissionDenied);
            }
        }
    }
}

#[tokio::test]
async fn cancelled_rename_submits_no_path_requests() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
    assert_failed(
        run(rename, [], true, true).await,
        io::ErrorKind::Interrupted,
    );
}

#[test]
fn ineligible_operands_are_rejected_before_channel_admission() {
    let file = attrs(0o100644);
    let dir = attrs(0o40755);
    let link = attrs(0o120777);
    let other = attrs(0o010644);
    for (source, expected, target, destination, previous) in [
        (SOURCE, &file, None, SOURCE, None),
        (b"/".as_slice(), &file, None, DESTINATION, None),
        (SOURCE, &file, None, b"/to/../item".as_slice(), None),
        (b"relative".as_slice(), &file, None, DESTINATION, None),
        (b"/from", &dir, None, SOURCE, None),
        (SOURCE, &file, None, b"/from", None),
        (SOURCE, &link, None, DESTINATION, None),
        (
            SOURCE,
            &link,
            Some(b"bad\0target".as_slice()),
            DESTINATION,
            None,
        ),
        (SOURCE, &other, None, DESTINATION, None),
        (SOURCE, &dir, None, DESTINATION, Some(&file)),
        (SOURCE, &file, None, DESTINATION, Some(&dir)),
    ] {
        assert!(
            matches!(Rename::new(source, expected, target, destination, previous),
            Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::InvalidInput)
        );
    }
}

#[path = "additional.rs"]
mod additional;

#[path = "authenticated.rs"]
mod authenticated;
