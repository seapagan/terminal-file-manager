#[path = "ignore/contracts.rs"]
mod contracts;
#[path = "ignore/preparation.rs"]
mod preparation;

use super::{
    Attrs, Event, FileAttributes, HOME, LIMIT, PASSWORD, Peer, SftpString, StatusCode, Subsystem,
    timeout,
};
use russh_sftp::protocol::SftpHandle;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use terminal_file_manager::{
    app::{Request, RequestKind},
    fs::IgnoreContext,
    workers::{Pool, Value},
};
use tokio::sync::{mpsc, oneshot};

pub(super) struct Files {
    contents: Mutex<HashMap<Vec<u8>, Vec<u8>>>,
    dangling_marker: Option<Vec<u8>>,
    gate: Mutex<Option<oneshot::Receiver<()>>>,
    opened: mpsc::UnboundedSender<Vec<u8>>,
    drive_paths: Option<bool>,
}

const DRIVE_HOME: &[u8] = b"/C:/fixture";

impl Files {
    pub(super) fn new(
        gate: oneshot::Receiver<()>,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (opened, reads) = mpsc::unbounded_channel();
        let root = [
            (under_home(b".git"), b"gitdir: /worktree".to_vec()),
            (b"/worktree/commondir".to_vec(), b"/common".to_vec()),
            (b"/common/info/exclude".to_vec(), b"repo.tmp\n".to_vec()),
            (
                under_home(b".gitconfig"),
                b"[core]\nexcludesFile = ~/global-ignore\n".to_vec(),
            ),
            (under_home(b"global-ignore"), b"global.tmp\n".to_vec()),
            (
                under_home(b".gitignore"),
                b"*.tmp\n/root-only\nraw-?.log\nexcluded/\nexact-\xff\n".to_vec(),
            ),
            (
                under_home(b"nest/.gitignore"),
                b"!keep.tmp\nonly-here\n/a\\\\b\n".to_vec(),
            ),
            (under_home(b"excluded/.gitignore"), b"!keep.tmp\n".to_vec()),
        ];
        (
            Arc::new(Self {
                contents: Mutex::new(root.into()),
                dangling_marker: None,
                gate: Mutex::new(Some(gate)),
                opened,
                drive_paths: None,
            }),
            reads,
        )
    }

    pub(super) fn browser() -> (Arc<Self>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (release, gate) = oneshot::channel();
        release.send(()).unwrap();
        let (files, reads) = Self::new(gate);
        *files.contents.lock().unwrap() = [
            (under_home(b".git/info/exclude"), b"entry-?\n".to_vec()),
            (
                under_home(b".config/git/ignore"),
                b"never-present\n".to_vec(),
            ),
        ]
        .into();
        (files, reads)
    }

    pub(super) fn stat(&self, id: u32, path: &[u8]) -> Option<Result<Attrs, StatusCode>> {
        if path == b"/dev/null" || path == under_home(b"denied/.gitignore") {
            return Some(Err(StatusCode::PermissionDenied));
        }
        if self.drive_paths == Some(true) && path.eq_ignore_ascii_case(b"/C:/fixture/NUL") {
            return Some(Err(StatusCode::Failure));
        }
        let files = self.contents.lock().unwrap();
        let (permissions, size) = if let Some(content) = files.get(path) {
            (0o100600, Some(content.len() as u64))
        } else if files.contains_key(&[path, b"/info/exclude"].concat()) {
            (0o040700, None)
        } else {
            return None;
        };
        Some(Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions: Some(permissions),
                size,
                ..Default::default()
            },
        }))
    }

    pub(super) fn realpath(&self, path: &[u8]) -> Option<&'static [u8]> {
        match path {
            b"." if self.drive_paths.is_some() => Some(DRIVE_HOME),
            b"C:\\fixture" if self.drive_paths == Some(true) => Some(DRIVE_HOME),
            _ => None,
        }
    }

    pub(super) fn lstat(&self, id: u32, path: &[u8]) -> Option<Result<Attrs, StatusCode>> {
        if self.dangling_marker.as_deref() == Some(path) {
            return Some(Ok(Attrs {
                id,
                attrs: FileAttributes {
                    permissions: Some(0o120777),
                    ..Default::default()
                },
            }));
        }
        self.stat(id, path)
    }

    pub(super) async fn open(&self, path: SftpString) -> Result<SftpHandle, StatusCode> {
        let _ = self.opened.send(path.as_bytes().to_vec());
        if path.as_bytes() == under_home(b".gitignore") {
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.await.map_err(|_| StatusCode::Failure)?;
            }
        }
        Ok(path.as_bytes().to_vec().into())
    }

    pub(super) fn read(
        &self,
        handle: &SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Vec<u8>, StatusCode> {
        let files = self.contents.lock().unwrap();
        let file = files.get(handle.as_bytes()).ok_or(StatusCode::NoSuchFile)?;
        let offset = usize::try_from(offset).unwrap();
        let rest = file
            .get(offset..)
            .filter(|rest| !rest.is_empty())
            .ok_or(StatusCode::Eof)?;
        Ok(rest[..rest.len().min(len as usize)].to_vec())
    }
}

fn under_home(path: &[u8]) -> Vec<u8> {
    [HOME, b"/", path].concat()
}

fn request(path: &[u8], refresh: bool, names: &[&[u8]]) -> Request {
    Request {
        pane: 1,
        generation: 1,
        path: None,
        kind: RequestKind::SftpIgnore {
            path: path.into(),
            entries: names
                .iter()
                .map(|name| (SftpString::from(*name), false))
                .collect(),
            refresh,
        },
    }
}

fn excluded(pool: &mut Pool) -> Option<HashSet<Vec<u8>>> {
    classification(pool).ok()
}

fn classification(pool: &mut Pool) -> Result<HashSet<Vec<u8>>, String> {
    let completion = pool.next(LIMIT).expect("Git ignore worker completion");
    match completion.value {
        Value::SftpIgnored(names) => Ok(names
            .into_iter()
            .map(|name| name.as_bytes().to_vec())
            .collect()),
        Value::Failed(error) => Err(error),
        _ => panic!("expected remote Git ignore classification"),
    }
}

fn names(entries: &[&[u8]]) -> HashSet<Vec<u8>> {
    entries.iter().map(|entry| entry.to_vec()).collect()
}

async fn setup(
    files: Arc<Files>,
    fixture: Subsystem,
) -> (
    Peer,
    Arc<terminal_file_manager::ssh::Session>,
    Pool,
    mpsc::UnboundedReceiver<Event>,
) {
    let (events, receiver) = mpsc::unbounded_channel::<Event>();
    let peer = Peer::start_with(Subsystem {
        events: Some(events),
        ignore: Some(files),
        ..fixture
    })
    .await;
    let session = Arc::new(
        peer.connect(super::Credentials::Password(PASSWORD))
            .await
            .unwrap(),
    );
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.attach_sftp(session.clone());
    (peer, session, pool, receiver)
}

const ENTRIES: &[&[u8]] = &[
    b"global.tmp",
    b"repo.tmp",
    b"existing.tmp",
    b"keep.tmp",
    b"only-here",
    b"root-only",
    b"raw-\xff.log",
    b"raw-\xef\xbf\xbd.log",
    b"exact-\xff",
    b"a\\b",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inherited_and_nested_rules_use_raw_names_and_cache_until_refresh() {
    let (release, gate) = oneshot::channel();
    let (files, mut reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files.clone(), Subsystem::default()).await;
    let dir = under_home(b"nest");
    let get = request(&dir, false, ENTRIES);
    pool.submit(get.clone());
    wait_for_rule_open(&mut reads).await;
    pool.submit(Request {
        kind: RequestKind::SftpListing(HOME.into()),
        ..get.clone()
    });
    assert!(matches!(
        pool.next(LIMIT).unwrap().value,
        Value::SftpListing(Ok(_))
    ));
    release.send(()).unwrap();
    let before = names(&[
        b"global.tmp",
        b"repo.tmp",
        b"existing.tmp",
        b"only-here",
        b"raw-\xff.log",
        b"exact-\xff",
        b"a\\b",
    ]);
    assert_eq!(excluded(&mut pool), Some(before.clone()));
    assert_excluded_parent(&mut pool);
    files
        .contents
        .lock()
        .unwrap()
        .insert(under_home(b".gitignore"), b"only-here\n".to_vec());
    while reads.try_recv().is_ok() {}
    pool.submit(get);
    assert_eq!(excluded(&mut pool), Some(before));
    assert!(
        reads.try_recv().is_err(),
        "a cached visit re-opened a rule source"
    );
    assert_empty_refresh(&mut pool, &mut reads);
    pool.submit(request(&dir, false, ENTRIES));
    assert_eq!(
        excluded(&mut pool),
        Some(names(&[b"global.tmp", b"repo.tmp", b"only-here", b"a\\b"]))
    );
    pool.submit(request(&under_home(b"denied"), false, ENTRIES));
    assert_eq!(excluded(&mut pool), None);
    close_fixture(peer, session, pool).await;
}

fn assert_empty_refresh(pool: &mut Pool, reads: &mut mpsc::UnboundedReceiver<Vec<u8>>) {
    pool.submit(request(&under_home(b"empty"), true, &[]));
    assert_eq!(excluded(pool), Some(HashSet::new()));
    assert!(
        reads.try_recv().is_err(),
        "empty refresh opened a rule source"
    );
}

fn assert_excluded_parent(pool: &mut Pool) {
    pool.submit(request(
        &under_home(b"excluded"),
        false,
        &[b"keep.tmp", b"other"],
    ));
    assert_eq!(excluded(pool), Some(names(&[b"keep.tmp", b"other"])));
}

async fn close_fixture(peer: Peer, session: Arc<terminal_file_manager::ssh::Session>, pool: Pool) {
    tokio::task::spawn_blocking(move || drop(pool))
        .await
        .unwrap();
    Arc::try_unwrap(session)
        .ok()
        .unwrap()
        .disconnect()
        .await
        .unwrap();
    peer.server_finished().await.unwrap();
}

pub(super) async fn wait_for_rule_open(reads: &mut mpsc::UnboundedReceiver<Vec<u8>>) {
    timeout(LIMIT, async {
        while reads.recv().await.unwrap() != under_home(b".gitignore") {}
    })
    .await
    .expect("server never received the root rule request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_slot_resumes_ignore_after_prioritising_a_listing() {
    let (release, gate) = oneshot::channel();
    let (files, mut reads) = Files::new(gate);
    let (observed, eof) = oneshot::channel();
    let fixture = Subsystem {
        max_sessions: Some(1),
        handoff: Some(observed),
        ..Subsystem::default()
    };
    let (peer, session, mut pool, _events) = setup(files, fixture).await;
    let ignore = request(HOME, false, &[b"global.tmp"]);
    pool.submit(ignore.clone());
    wait_for_rule_open(&mut reads).await;
    pool.submit(Request {
        kind: RequestKind::SftpListing(HOME.into()),
        ..ignore
    });
    let (channel, server) = timeout(LIMIT, eof).await.unwrap().unwrap();
    release.send(()).unwrap();
    server.close(channel).await.unwrap();
    assert!(matches!(
        pool.next(LIMIT).unwrap().value,
        Value::SftpListing(Ok(_))
    ));
    assert_eq!(excluded(&mut pool), Some(names(&[b"global.tmp"])));
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_superseded_rule_read_releases_the_lane_and_the_ssh_session_remains_usable() {
    let (release, gate) = oneshot::channel();
    let (files, mut reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files, Subsystem::default()).await;
    pool.submit(request(HOME, false, ENTRIES));
    wait_for_rule_open(&mut reads).await;
    let newest = Request {
        generation: 2,
        ..request(&under_home(b"denied"), false, ENTRIES)
    };
    pool.submit(newest.clone());
    let cancelled = pool.next(LIMIT).unwrap();
    assert_eq!(cancelled.request.generation, 1);
    assert!(matches!(cancelled.value, Value::Cancelled));
    release.send(()).unwrap();
    let result = pool.next(LIMIT).unwrap();
    assert_eq!(result.request.generation, 2);
    assert!(matches!(result.value, Value::Failed(error) if error.contains("Permission denied")));
    pool.submit(Request {
        kind: RequestKind::SftpListing(HOME.into()),
        ..newest
    });
    assert!(matches!(
        pool.next(LIMIT).unwrap().value,
        Value::SftpListing(Ok(_))
    ));
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dangling_nested_checkout_marker_prevents_ancestor_classification() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (mut files, mut reads) = Files::new(gate);
    Arc::get_mut(&mut files).unwrap().dangling_marker = Some(under_home(b"nest/.git"));
    let (peer, session, mut pool, _events) = setup(files, Subsystem::default()).await;
    pool.submit(request(&under_home(b"nest"), false, &[b"global.tmp"]));
    let error = classification(&mut pool).unwrap_err();
    assert!(
        error.contains("Remote .git marker has no resolvable target"),
        "{error}"
    );
    assert!(reads.try_recv().is_err(), "ancestor rules were read");
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkout_config_prefers_its_byte_exact_excludes_path_over_home_config() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (files, _reads) = Files::new(gate);
    {
        let mut contents = files.contents.lock().unwrap();
        contents.insert(
            b"/common/config".to_vec(),
            b"[core]\n excludesFile = \"private-\xff excludes\"\n".to_vec(),
        );
        contents.insert(
            under_home(b"private-\xff excludes"),
            b"checkout.cache\n".to_vec(),
        );
        contents.insert(under_home(b"global-ignore"), b"home.cache\n".to_vec());
    }
    let (peer, session, mut pool, _events) = setup(files, Subsystem::default()).await;
    pool.submit(request(HOME, false, &[b"home.cache", b"checkout.cache"]));
    assert_eq!(excluded(&mut pool), Some(names(&[b"checkout.cache"])));
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_config_distinguishes_an_invalid_source_from_an_empty_override() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (files, _reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files.clone(), Subsystem::default()).await;
    for (home, checkout, expected) in [
        (
            "[core]\nexcludesFile = \"unfinished",
            "excludesFile = ~/global-ignore",
            None,
        ),
        (
            "[core]\nexcludesFile = ~/global-ignore",
            "excludesFile =",
            Some(HashSet::new()),
        ),
    ] {
        {
            let mut contents = files.contents.lock().unwrap();
            contents.insert(under_home(b".gitconfig"), home.as_bytes().to_vec());
            contents.insert(
                b"/common/config".to_vec(),
                format!("[core]\n{checkout}\n").into_bytes(),
            );
            contents.insert(under_home(b"global-ignore"), b"untracked.cache\n".to_vec());
        }
        pool.submit(request(HOME, true, &[b"untracked.cache"]));
        assert_eq!(excluded(&mut pool), expected, "{checkout}");
    }
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relative_excludes_from_global_configs_use_the_checkout_root() {
    for config in [
        under_home(b".gitconfig"),
        under_home(b".config/git/config"),
        b"/etc/gitconfig".to_vec(),
    ] {
        let (release, gate) = oneshot::channel();
        release.send(()).unwrap();
        let (files, _reads) = Files::new(gate);
        {
            let mut contents = files.contents.lock().unwrap();
            contents.remove(&under_home(b".gitconfig"));
            contents.extend([
                (config, b"[core]\nexcludesFile = excludes-\xff\n".to_vec()),
                (under_home(b"repo/.git/info/exclude"), Vec::new()),
                (under_home(b"repo/excludes-\xff"), b"root.cache\n".to_vec()),
                (under_home(b"excludes-\xff"), b"home.cache\n".to_vec()),
                (
                    under_home(b"repo/sub/excludes-\xff"),
                    b"sub.cache\n".to_vec(),
                ),
            ]);
        }
        let (peer, session, mut pool, _events) = setup(files, Subsystem::default()).await;
        pool.submit(request(
            &under_home(b"repo/sub"),
            false,
            &[b"root.cache", b"home.cache", b"sub.cache"],
        ));
        assert_eq!(excluded(&mut pool), Some(names(&[b"root.cache"])));
        close_fixture(peer, session, pool).await;
    }
}
