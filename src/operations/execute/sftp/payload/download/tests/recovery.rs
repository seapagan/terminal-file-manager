use super::*;

#[cfg(unix)]
#[tokio::test]
async fn download_missing_link_at_either_readlink_prevents_publication() {
    for staged in [false, true] {
        let mut fixture = Fixture::new(EntryKind::Link, link_attrs());
        if staged {
            fixture.wire.stats.push_back(Ok(link_attrs()));
            fixture
                .wire
                .links
                .push_back(Ok(fixture.target.clone().unwrap()));
        }
        fixture.wire.stats.push_back(Ok(link_attrs()));
        fixture
            .wire
            .links
            .push_back(Err(io::ErrorKind::NotFound.into()));
        let mut job = Job::new(false, |_| Decision::Replace);
        let error = fixture.run(&mut job, None).await.unwrap_err();
        assert_eq!(error.outcome, Outcome::Changed);
        assert!(job.errors.is_empty());
        assert!(fixture.wire.links.is_empty());
        assert_eq!(fixture.wire.parent_checks, 1);
        fixture.assert_directory(0);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn abandoned_download_link_never_writes_into_a_replaced_stage() {
    use crate::operations::staging::AFTER_STAGE_DIRECTORY;
    use std::fs;

    let mut fixture = Fixture::new(EntryKind::Link, link_attrs());
    fixture.wire.stats.push_back(Ok(fixture.expected.clone()));
    fixture
        .wire
        .links
        .push_back(Ok(b"target".as_slice().into()));
    AFTER_STAGE_DIRECTORY.set(Some(|stage| {
        fs::rename(stage, stage.with_file_name("original")).unwrap();
        fs::create_dir(stage).unwrap();
    }));
    let mut job = Job::new(false, |_| {
        panic!("invalid stage reached claim or publication")
    });
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    let recovery = fixture.result.recovery.as_ref().unwrap();
    assert!(recovery.allows_sftp_exit());
    let stage = recovery.staging_path().unwrap();
    assert!(fs::read_dir(stage).unwrap().next().is_none());
    assert!(stage.with_file_name("original").is_dir());
    assert!(!fixture.path.is_symlink());
}

#[test]
fn unacknowledged_download_publication_still_requires_native_reconciliation() {
    use crate::operations::{Operation, Plan, Record, reconcile};

    let mut fixture = Fixture::regular(b"contents".to_vec());
    let mut stage = OwnedStage::create_download(&fixture.path, None, &mut fixture.result).unwrap();
    stage.file.as_mut().unwrap().write_all(b"contents").unwrap();
    stage.seal().unwrap();
    stage.commit(&fixture.path, false).unwrap();
    // The rename took effect, but the caller did not receive its acknowledgement.
    let error = finish_download(
        stage,
        Err(unknown("rename acknowledgement lost".into())),
        &fixture.path,
        None,
        &mut fixture.result,
    )
    .unwrap_err();
    fixture.result.finish(Err(error));
    let recovery = fixture.result.recovery.as_ref().unwrap();
    assert!(matches!(recovery, Recovery::Native(_)) && !recovery.allows_sftp_exit());
    let root = recovery.staging_path().unwrap().to_owned();
    assert!(root.is_dir());
    let mut plan = Plan::mkdir(fixture._root.path().into());
    plan.operation = Operation::Move;
    let record = Record {
        entries: vec![fixture.result],
    };
    assert!(record.unresolved() && record.retains_operands());
    let record = reconcile(&plan, record, &AtomicBool::new(false));
    assert_eq!(record.entries[0].outcome, Outcome::CopiedSourceRetained);
    assert!(!root.exists());
    assert_eq!(std::fs::read(fixture.path).unwrap(), b"contents");
}
