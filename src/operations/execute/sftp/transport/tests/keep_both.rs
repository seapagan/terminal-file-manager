use super::*;
use crate::{operations::backend::SftpPlan, ssh::test_sftp};
use std::sync::atomic::AtomicUsize;

const COLLISIONS: usize = 32;
const LATE_BYTES: &[u8] = b"late contender";

#[derive(Clone, Default)]
pub(super) struct Lookup(Arc<Observations>);

#[derive(Default)]
struct Observations {
    initializations: AtomicUsize,
    lstats: AtomicUsize,
    late_contender: Mutex<Option<SftpString>>,
}

#[derive(Clone, Copy)]
struct Counts {
    opens: usize,
    initializations: usize,
    lstats: usize,
}

impl Counts {
    fn since(self, earlier: Self) -> Self {
        Self {
            opens: self.opens - earlier.opens,
            initializations: self.initializations - earlier.initializations,
            lstats: self.lstats - earlier.lstats,
        }
    }
}

impl Lookup {
    pub(super) fn initialized(&self) {
        self.0.initializations.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn inspected(&self, path: &[u8]) {
        if path.starts_with(COPIED) && path[COPIED.len()..].starts_with(b" (copy ") {
            self.0.lstats.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn is_late_contender(&self, path: &[u8]) -> bool {
        self.0
            .late_contender
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|late| late.as_bytes() == path)
    }

    fn counts(&self, opens: &AtomicUsize) -> Counts {
        Counts {
            opens: opens.load(Ordering::Relaxed),
            initializations: self.0.initializations.load(Ordering::Relaxed),
            lstats: self.0.lstats.load(Ordering::Relaxed),
        }
    }
}

impl DirectoryPeer {
    pub(super) fn list_links(&self) -> Vec<File> {
        if self.keep_both.is_none() {
            let mut file = File::dummy(LEAF);
            file.attrs = link_attrs();
            return vec![file];
        }
        self.links
            .lock()
            .unwrap()
            .iter()
            .map(|path| {
                let name = path.as_bytes().rsplit(|&b| b == b'/').next().unwrap();
                let mut file = File::dummy(name);
                file.attrs = link_attrs();
                file
            })
            .collect()
    }

    pub(super) fn link_exists(&self, path: &SftpString) -> bool {
        self.links.lock().unwrap().iter().any(|entry| {
            entry == path
                || self.keep_both.is_some()
                    && entry.as_bytes().eq_ignore_ascii_case(path.as_bytes())
        })
    }

    pub(super) fn observe_keep_both(&self, path: &[u8]) -> Option<FileAttributes> {
        let lookup = self.keep_both.as_ref()?;
        lookup.inspected(path);
        lookup.is_late_contender(path).then(|| FileAttributes {
            size: Some(LATE_BYTES.len() as u64),
            permissions: Some(0o100640),
            ..Default::default()
        })
    }

    pub(super) fn assert_rename_target(&self, target: &SftpString) {
        if let Some(lookup) = &self.keep_both {
            assert!(!lookup.is_late_contender(target.as_bytes()));
            assert!(!self.link_exists(target));
        } else {
            assert!(matches!(target.as_bytes(), LINK | MOVED | COPIED));
        }
    }
}

#[tokio::test]
async fn missing_source_after_verification_does_not_trigger_a_collision_lookup() {
    let wire = DirectoryPeer::listing();
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(wire.clone(), opens.clone()).await;
    let mut verified = None;
    let record = execute_with_transport(
        &plan(&session),
        Options::default(),
        &AtomicBool::new(false),
        &session,
        |event| {
            if matches!(
                event,
                Event::Progress {
                    stage: Stage::Verified,
                    ..
                }
            ) {
                verified = Some(opens.load(Ordering::Relaxed));
                wire.remove_link(&LINK.into()).unwrap();
            }
            assert!(!matches!(event, Event::Conflict { .. }));
            Decision::Replace
        },
    )
    .await;
    let entry = &record.entries[0];
    assert_eq!(entry.outcome, Outcome::Changed, "{entry:?}");
    assert!(!entry.destination_committed && entry.recovery.is_none());
    assert!(wire.links.lock().unwrap().is_empty());
    // Source parents, source LSTAT, guarded private stage discard.
    assert_eq!(opens.load(Ordering::Relaxed) - verified.unwrap(), 3);
    test_sftp::finish(session, peer).await;
}

#[tokio::test]
async fn keep_both_scopes_32_lookup_aliases_and_protects_late_contenders() {
    for late in [false, true] {
        check_keep_both(late).await;
    }
}

async fn check_keep_both(late: bool) {
    let alias_prefix = [ROOT, b"/COPIED-LINK"].concat();
    let aliases = (1..=COLLISIONS).map(|number| candidate(&alias_prefix, number).into());
    let mut expected: Vec<_> = [LINK.into(), COPIED.into()]
        .into_iter()
        .chain(aliases)
        .collect();
    let links = Arc::new(Mutex::new(expected.clone()));
    let lookup = Lookup::default();
    let opens = Arc::new(AtomicUsize::new(0));
    let (session, peer) = test_sftp::connect_counting_opens(
        DirectoryPeer {
            links: links.clone(),
            keep_both: Some(lookup.clone()),
            ..Default::default()
        },
        opens.clone(),
    )
    .await;
    let candidate = candidate(COPIED, COLLISIONS + 1);
    let plan = plan(&session);
    let (record, search_end) = review(&session, &plan, &candidate, &lookup, &opens, late).await;
    let publication = lookup.counts(&opens).since(search_end);
    println!(
        "after Keep-both claim (publication/verification): OPEN={}, INIT={}, candidate LSTAT={}",
        publication.opens, publication.initializations, publication.lstats
    );
    let entry = &record.entries[0];
    if late {
        assert!(lookup.is_late_contender(&candidate));
        assert_eq!(entry.outcome, Outcome::Skipped, "{record:?}");
        assert_eq!(
            entry.destination,
            Some(OperationPath::Sftp(remote_path(&session, &candidate)))
        );
        assert!(!entry.destination_committed, "{record:?}");
    } else {
        assert_eq!(entry.outcome, Outcome::Completed, "{record:?}");
        expected.push(candidate.into());
    }
    assert_inventory(links.lock().unwrap().clone(), expected);
    test_sftp::finish(session, peer).await;
}

fn assert_inventory(mut actual: Vec<SftpString>, mut expected: Vec<SftpString>) {
    for paths in [&mut actual, &mut expected] {
        paths.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    }
    assert_eq!(actual, expected);
}

async fn review(
    session: &Session,
    plan: &Plan,
    candidate: &[u8],
    lookup: &Lookup,
    opens: &AtomicUsize,
    late: bool,
) -> (Record, Counts) {
    let mut start = None;
    let mut end = None;
    let mut late_reviews = 0;
    let record = execute_with_transport(
        plan,
        Options::default(),
        &AtomicBool::new(false),
        session,
        |event| match event {
            Event::Conflict { .. } if start.is_none() => {
                start = Some(lookup.counts(opens));
                Decision::KeepBoth
            }
            Event::Conflict { destination, .. } => {
                assert_eq!(destination.remote_path(), Some(candidate));
                late_reviews += 1;
                Decision::Skip
            }
            Event::ReserveDestination(OperationPath::Sftp(path)) if end.is_none() => {
                assert_eq!(path.as_bytes(), candidate);
                end = Some(lookup.counts(opens));
                if late {
                    lookup
                        .0
                        .late_contender
                        .lock()
                        .unwrap()
                        .replace(candidate.into());
                }
                Decision::Replace
            }
            Event::ReserveDestination(_) => Decision::Replace,
            _ => Decision::Skip,
        },
    )
    .await;
    assert_eq!(late_reviews, usize::from(late));
    let end = end.expect("first vacant candidate was reserved");
    assert_search_budget(end.since(start.unwrap()));
    (record, end)
}

fn assert_search_budget(search: Counts) {
    println!(
        "Keep-both candidate selection: OPEN={}, INIT={}, candidate LSTAT={}",
        search.opens, search.initializations, search.lstats
    );
    assert!(search.initializations <= 2);
    assert!(search.opens <= 2);
    assert_eq!(search.lstats, COLLISIONS + 1);
}

fn candidate(base: &[u8], number: usize) -> Vec<u8> {
    [base, format!(" (copy {number})").as_bytes()].concat()
}

fn plan(session: &Session) -> Plan {
    let root = remote_path(session, ROOT);
    let mut plan = Plan::mkdir(Default::default());
    plan.destination = None;
    plan.operation = Operation::Copy;
    plan.incoming_name = Some("copied-link".into());
    plan.sftp = Some(SftpPlan {
        source: Some(root.clone()),
        destination: Some(root),
        route: SftpRoute::SameEndpoint,
        options: Options::default(),
    });
    plan.operands
        .push(Item::remote(&remote_path(session, LINK), link_attrs()).entry);
    plan
}
