use super::*;
use crate::{
    operations::{Outcome, Queue, SftpRoute, Update, backend::SftpPlan},
    ssh::{Session, test_sftp},
};
use russh_sftp::{
    protocol::{Attrs, File, Handle, Name, SftpHandle, SftpString, Status, StatusCode, Version},
    server::{Handler, StatusReply},
};
use std::{collections::HashMap, sync::Mutex, time::Duration};

const TREE: &[u8] = b"/parent/tree";
const LINK: &[u8] = b"/parent/tree/link";
const TARGET: &[u8] = b"../dangling-\xff";

#[derive(Clone)]
struct Node {
    attrs: FileAttributes,
    target: Option<SftpString>,
}

#[derive(Clone, Default)]
struct Wire {
    nodes: Arc<Mutex<BTreeMap<Vec<u8>, Node>>>,
    read: bool,
    requests: Arc<Mutex<PreviewRequests>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct PreviewRequests {
    initializations: usize,
    stats: usize,
    directories: usize,
    removals: usize,
}

impl Wire {
    fn insert(&self, path: &[u8], permissions: u32, size: Option<u64>, target: Option<&[u8]>) {
        self.nodes.lock().unwrap().insert(
            path.into(),
            Node {
                attrs: FileAttributes {
                    permissions: Some(permissions),
                    size,
                    mtime: Some(42),
                    ..Default::default()
                },
                target: target.map(SftpString::from),
            },
        );
    }
}

impl Handler for Wire {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        panic!("unexpected request in read-only SFTP preview");
    }

    async fn init(
        &mut self,
        _: u32,
        _: HashMap<String, String>,
    ) -> std::result::Result<Version, Self::Error> {
        self.requests.lock().unwrap().initializations += 1;
        Ok(Version::new())
    }

    async fn lstat(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Attrs, Self::Error> {
        self.requests.lock().unwrap().stats += 1;
        let nodes = self.nodes.lock().unwrap();
        let entry = nodes.get(path.as_bytes()).ok_or(StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: entry.attrs.clone(),
        })
    }

    async fn opendir(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Handle, Self::Error> {
        self.requests.lock().unwrap().directories += 1;
        assert_eq!(
            self.nodes.lock().unwrap()[path.as_bytes()]
                .attrs
                .file_type(),
            FileType::Dir
        );
        self.read = false;
        Ok(Handle {
            id,
            handle: path.as_bytes().into(),
        })
    }

    async fn readdir(
        &mut self,
        id: u32,
        path: SftpHandle,
    ) -> std::result::Result<Name, Self::Error> {
        if std::mem::replace(&mut self.read, true) {
            return Err(StatusCode::Eof.into());
        }
        let prefix = [path.as_bytes(), b"/"].concat();
        let files = self
            .nodes
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter_map(|(path, node)| {
                let name = path.strip_prefix(prefix.as_slice())?;
                if name.contains(&b'/') {
                    return None;
                }
                let mut file = File::dummy(name);
                file.attrs = node.attrs.clone();
                Some(file)
            })
            .collect();
        Ok(Name { id, files })
    }

    async fn readlink(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Name, Self::Error> {
        let nodes = self.nodes.lock().unwrap();
        let link = nodes[path.as_bytes()]
            .target
            .as_ref()
            .expect("READLINK only for symlinks");
        Ok(Name {
            id,
            files: vec![File::dummy(link.as_bytes())],
        })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> std::result::Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    async fn remove(&mut self, _: u32, _: SftpString) -> std::result::Result<Status, Self::Error> {
        self.requests.lock().unwrap().removals += 1;
        Err(StatusCode::PermissionDenied.into())
    }

    async fn rmdir(
        &mut self,
        id: u32,
        path: SftpString,
    ) -> std::result::Result<Status, Self::Error> {
        self.remove(id, path).await
    }
}

fn wire() -> Wire {
    let wire = Wire::default();
    for path in [b"/".as_slice(), b"/parent", TREE, b"/parent/tree/nested"] {
        wire.insert(path, 0o40755, None, None);
    }
    wire.insert(LINK, 0o120777, None, Some(TARGET));
    wire.insert(b"/parent/tree/nested/file-\xfe", 0o100644, Some(7), None);
    wire.insert(b"/parent/sibling", 0o100644, Some(5), None);
    wire
}

fn roots(wire: &Wire, session: &Session, paths: &[&[u8]]) -> (Plan, SftpPath) {
    let parent = SftpPath::new(
        session.direct_endpoint().unwrap(),
        session.filesystem_identity(),
        b"/parent",
    )
    .unwrap();
    let mut plan = Plan::mkdir(Default::default());
    plan.operation = Operation::Delete;
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: Some(parent.clone()),
        destination: None,
        route: SftpRoute::Standalone,
        options: Default::default(),
    });
    for &raw in paths {
        let name = raw.rsplit(|&byte| byte == b'/').next().unwrap();
        let attrs = wire.nodes.lock().unwrap()[raw].attrs.clone();
        plan.operands
            .push(Entry::from_sftp_metadata(raw.into(), name.into(), attrs, 0));
    }
    (plan, parent)
}

#[tokio::test]
async fn scoped_inventory_stops_at_changed_root_without_enumerating_descendants() {
    let wire = wire();
    for index in 0..100 {
        wire.insert(
            format!("/parent/tree/item-{index}").as_bytes(),
            0o100600,
            Some(1),
            None,
        );
    }
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, parent) = roots(&wire, &session, &[TREE]);
    let cancel = AtomicBool::new(false);
    let preview = Preview::capture_sftp_session(&plan, &session, &cancel)
        .await
        .unwrap();
    assert_eq!(preview.files, 102);
    let tree = parent.child(b"tree").unwrap();
    for (changed, stats, directories) in [(false, 111, 2), (true, 3, 0)] {
        *wire.requests.lock().unwrap() = PreviewRequests::default();
        if changed {
            wire.insert(TREE, 0o40700, None, None);
        }
        let result = scoped(&session, &cancel, async |sftp| {
            preview
                .validate_sftp_root(&tree, sftp, &cancel, Into::into)
                .await
        })
        .await
        .unwrap();
        assert_eq!(
            result.err().map(|error| error.outcome),
            changed.then_some(Outcome::Changed)
        );
        assert_eq!(
            *wire.requests.lock().unwrap(),
            PreviewRequests {
                initializations: 1,
                stats,
                directories,
                removals: 0,
            }
        );
    }
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_freezes_exact_roots_and_rejects_changed_link_or_membership() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, parent) = roots(&wire, &session, &[TREE, b"/parent/sibling"]);
    let cancel = AtomicBool::new(false);
    let preview = Preview::capture_sftp(&plan, &session, &cancel)
        .await
        .unwrap();
    let tree = parent.child(b"tree").unwrap();
    assert_inventory(&preview, &tree, &parent);
    preview
        .validate_sftp_root(&tree, &session, &cancel, Into::into)
        .await
        .unwrap();
    wire.insert(LINK, 0o120777, None, Some(b"../dangling-\xfe"));
    let changed = preview
        .validate_sftp_root(&tree, &session, &cancel, Into::into)
        .await
        .unwrap_err();
    assert_eq!(changed.outcome, Outcome::Changed);
    assert_inventory(&preview, &tree, &parent);
    wire.insert(LINK, 0o120777, None, Some(TARGET));
    wire.insert(b"/parent/tree/new", 0o100644, Some(9), None);
    assert_eq!(
        preview
            .validate_sftp_root(&tree, &session, &cancel, Into::into)
            .await
            .unwrap_err()
            .outcome,
        Outcome::Changed
    );
    test_sftp::finish(session, peer).await;
}

fn assert_inventory(preview: &Preview, tree: &SftpPath, parent: &SftpPath) {
    assert_eq!(
        (preview.files, preview.directories, preview.bytes),
        (3, 2, 12 + TARGET.len() as u64)
    );
    let entries = preview.sftp_entries(tree).unwrap();
    let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_bytes()).collect();
    assert_eq!(
        paths,
        [
            LINK,
            b"/parent/tree/nested/file-\xfe",
            b"/parent/tree/nested",
            TREE
        ]
    );
    assert_eq!(entries[0].link_target.as_ref().unwrap().as_bytes(), TARGET);
    assert_eq!(entries[1].attributes.size, Some(7));
    assert_eq!(
        preview
            .sftp_entries(&parent.child(b"sibling").unwrap())
            .unwrap()
            .len(),
        1
    );
    assert!(preview.sftp_entries(parent).is_none());
}

#[tokio::test]
async fn preview_never_traverses_a_replaced_ancestor_and_honours_cancellation() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, _) = roots(&wire, &session, &[TREE]);
    let cancel = AtomicBool::new(true);
    assert_eq!(
        Preview::capture_sftp(&plan, &session, &cancel)
            .await
            .unwrap_err()
            .outcome,
        Outcome::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    wire.insert(b"/parent", 0o120777, None, Some(b"/elsewhere"));
    assert_eq!(
        Preview::capture_sftp(&plan, &session, &cancel)
            .await
            .unwrap_err()
            .outcome,
        Outcome::Changed
    );
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn queued_remote_preview_retains_lease_and_returns_the_counted_plan() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let session = Arc::new(session);
    let (plan, parent) = roots(&wire, &session, &[TREE, b"/parent/sibling"]);
    let lease = Arc::clone(&session);
    let preview = tokio::task::spawn_blocking(move || {
        let mut pool = crate::workers::Pool::new(Default::default()).unwrap();
        pool.attach_sftp(lease);
        let approval = plan.approve_sftp_mutation(&pool).unwrap();
        pool.release_ssh(1);
        let mut queue = Queue::new().unwrap();
        let id = queue.preview_sftp(approval).unwrap();
        let Some(Update::Started { id: started }) = queue.next(Duration::from_secs(5)) else {
            panic!("queued preview did not start");
        };
        assert_eq!(started, id);
        let Some(Update::Preview {
            id: completed,
            plan,
        }) = queue.next(Duration::from_secs(5))
        else {
            panic!("queued preview did not return its plan");
        };
        assert_eq!(completed, id);
        plan.preview.unwrap()
    })
    .await
    .unwrap();
    assert_inventory(&preview, &parent.child(b"tree").unwrap(), &parent);
    test_sftp::finish(Arc::try_unwrap(session).ok().unwrap(), peer).await;
}

#[test]
fn listing_rejects_duplicates_and_paths_outside_the_approved_parent() {
    let parent = SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse("fixture@host").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([5; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        b"/parent",
    )
    .unwrap();
    let entry =
        |path: &[u8]| Entry::from_sftp_metadata(path.into(), "item".into(), Default::default(), 0);
    let duplicate = child_paths(
        &parent,
        [entry(b"/parent/item"), entry(b"/parent/item")].into_iter(),
    );
    assert!(duplicate.unwrap_err().detail.contains("duplicate child"));
    let outside = child_paths(&parent, [entry(b"/outside/item")].into_iter());
    assert!(
        outside
            .unwrap_err()
            .detail
            .contains("outside the approved directory")
    );
}

#[tokio::test]
async fn preview_refuses_a_file_without_an_exact_size() {
    let wire = wire();
    wire.insert(b"/parent/sibling", 0o100644, None, None);
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (plan, _) = roots(&wire, &session, &[b"/parent/sibling"]);
    let error = Preview::capture_sftp(&plan, &session, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert!(error.detail.contains("requires the file size"));
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn preview_depth_limit_refuses_a_nonempty_directory_at_the_boundary() {
    let wire = wire();
    let (session, peer) = test_sftp::connect(wire.clone()).await;
    let (_, parent) = roots(&wire, &session, &[TREE]);
    let tree = parent.child(b"tree").unwrap();
    let cancel = AtomicBool::new(false);
    let mut scan = Scan {
        classify: safety::Failure::from,
        session: &session,
        cancel: &cancel,
    };
    let attrs = scan.stat(&tree).await.unwrap();
    let mut visits = 0;
    let error = scan
        .walk(&tree, attrs, MAX_DEPTH, &mut |_, _, _| {
            visits += 1;
            Ok(())
        })
        .await
        .unwrap_err();
    assert!(
        error
            .detail
            .contains("SFTP inventory exceeds the recursive preview depth limit")
    );
    assert_eq!(visits, 1, "no descendant may be visited past the limit");
    test_sftp::finish(session, peer).await;
}

mod boundaries;
mod depth;
mod trash;
