use super::*;

#[test]
fn a_future_destination_conflicts_with_its_native_parent_through_an_opaque_alias() {
    let root = tempfile::tempdir().unwrap();
    let parent = crate::fs::inspect(root.path());
    let source = source_claim(&parent, Operation::Delete, None).unwrap();
    let mut target = destination_claim(&root.path().join("new"), true).unwrap();
    // Bind aliases can preserve native identity without sharing a lexical prefix.
    target.path = PathBuf::from("opaque-native-alias/new");
    assert!(native_conflicts(&source, &target));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}
fn sftp_target(plan: &mut Plan, host: &str, key: u8, path: &[u8]) {
    use crate::ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint};
    use russh::keys::ssh_key::Fingerprint;
    let destination = super::super::SftpPath::new(
        Endpoint::parse(host).unwrap(),
        FilesystemIdentity {
            host_key: Fingerprint::Sha256([key; 32]),
            authentication: Authentication::Password,
        },
        path,
    )
    .unwrap();
    plan.destination = None;
    plan.sftp = Some(super::super::backend::SftpPlan {
        source: None,
        destination: Some(destination),
        route: super::super::SftpRoute::Upload,
        options: super::super::Options::default(),
    });
}

#[test]
fn sftp_overlap_across_accounts_retains_only_acquired_claims() {
    let root = tempfile::tempdir().unwrap();
    let paths: Vec<_> = ["holding", "waiting", "independent"]
        .into_iter()
        .map(|directory| {
            let directory = root.path().join(directory);
            std::fs::create_dir(&directory).unwrap();
            std::fs::create_dir(directory.join("Item")).unwrap();
            directory.join("Item")
        })
        .collect();
    let upload = |index: usize| {
        Plan::paths(
            Operation::Move,
            vec![paths[index].clone()],
            Some(root.path().into()),
        )
        .unwrap()
    };
    let mut holding = upload(0_usize);
    let mut waiting = upload(1_usize);
    let mut independent = upload(2_usize);
    sftp_target(&mut holding, "one@host", 1, b"/data");
    sftp_target(&mut waiting, "two@host", 1, b"/data/Item/child");
    sftp_target(&mut independent, "two@other", 1, b"/data/Item/child");

    let mut coordinator = Coordinator::default();
    assert!(coordinator.acquire(1, &holding).unwrap());
    coordinator.quarantine(1);
    assert!(!coordinator.acquire(2, &waiting).unwrap());
    assert!(coordinator.acquire(3, &independent).unwrap());
    let local = Plan::paths(Operation::Delete, vec![paths[1].clone()], None).unwrap();
    assert!(coordinator.acquire(4, &local).unwrap());
    coordinator.release(4);
    sftp_target(&mut independent, "two@host", 1, b"/data/item/child");
    coordinator.release(3);
    assert!(!coordinator.acquire(3, &independent).unwrap());
    assert!(!coordinator.acquire_with_distinct_names(3, &independent));
    coordinator.release(1);
    assert!(coordinator.acquire(3, &independent).unwrap());
    assert!(coordinator.acquire_with_distinct_names(2, &waiting));
}

impl Coordinator {
    pub(in crate::operations) fn reserve_destination(
        &mut self,
        job: u64,
        path: super::super::OperationPath,
    ) -> io::Result<bool> {
        self.reserve(job, path, &[], &Evidence::default())
            .map(|admission| matches!(admission, Admission::Granted))
    }

    pub(in crate::operations) fn acquire_with_distinct_names(
        &mut self,
        job: u64,
        plan: &Plan,
    ) -> bool {
        let mut blocker = None;
        with_distinct_names(|evidence| self.acquire_pending(job, plan, &mut blocker, evidence))
    }

    pub(in crate::operations) fn reserve_with_distinct_names(
        &mut self,
        job: u64,
        path: super::super::OperationPath,
    ) -> bool {
        with_distinct_names(|evidence| self.reserve(job, path.clone(), &[], evidence))
    }
}

fn with_distinct_names(mut admit: impl FnMut(&Evidence) -> io::Result<Admission>) -> bool {
    match admit(&Evidence::default()).unwrap() {
        Admission::Granted => true,
        Admission::Waiting => false,
        Admission::Inspect(pairs) => {
            let evidence = pairs.evidence;
            matches!(admit(&evidence).unwrap(), Admission::Granted)
        }
    }
}

mod reservations;
mod retry_stages;

#[test]
fn sftp_claims_use_raw_components_and_verified_service_identity() {
    use crate::ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint};
    use russh::keys::ssh_key::Fingerprint;

    let path = |host, key, bytes: &[u8]| {
        super::super::SftpPath::new(
            Endpoint::parse(host).unwrap(),
            FilesystemIdentity {
                host_key: Fingerprint::Sha256([key; 32]),
                authentication: Authentication::Password,
            },
            bytes,
        )
        .unwrap()
    };
    let root = path("a@host", 1, "/D/Ä".as_bytes());
    assert!(root.overlaps(&path("b@HOST", 1, "/D/Ä/child".as_bytes())));
    assert!(path("a@[::1]", 1, b"/data").overlaps(&path("b@[0:0::1]", 1, b"/data/item")));
    for independent in [
        path("b@host", 1, "/D/ä/child".as_bytes()),
        path("b@host", 1, "/d/Ä".as_bytes()),
        path("b@host", 1, "/D/Ä-more".as_bytes()),
        path("b@other", 1, "/D/Ä".as_bytes()),
        path("b@host:2222", 1, "/D/Ä".as_bytes()),
        path("b@host", 2, "/D/Ä".as_bytes()),
    ] {
        assert!(!root.overlaps(&independent));
        assert!(!independent.overlaps(&root));
    }
    assert!(path("a@host", 1, b"/raw/\xff").overlaps(&path("b@host", 1, b"/raw/\xff/child")));
}
