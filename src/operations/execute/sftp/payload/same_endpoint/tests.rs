use super::*;
use crate::operations::execute::sftp::payload::tests::*;

fn regular_copy() -> (Item, EntryResult, StageHandle, Wire) {
    let expected = regular(29);
    let source = Item::remote(&remote(SAME_SOURCE), expected.clone());
    let mut result = result(Path::new("unused"), true, EntryKind::File);
    result.source = source.path.clone();
    let stage = StageHandle::new(expected);
    (source, result, stage, Wire::default())
}

#[tokio::test]
async fn verified_regular_copy_preserves_the_selected_transport_and_checksum() {
    for streamed in [false, true] {
        let (source, mut result, stage, mut wire) = regular_copy();
        let operations = stage.operations.clone();
        let expected = stage.attributes.clone();
        wire.stats.extend([Ok(expected.clone()), Ok(expected)]);
        wire.upload = Some(Ok(stage));
        let mut job = Job::new(true, |_| Decision::Replace);

        let copy = copy_leaf(
            &mut job,
            &mut wire,
            &source,
            &remote(REMOTE),
            (None, streamed),
            &mut result,
        )
        .await
        .unwrap();

        assert_eq!(wire.remote_streamed, Some(streamed));
        assert!(wire.options.unwrap().checksum);
        assert_eq!(copy.attributes.size, Some(29));
        assert_eq!(result.bytes, 29);
        assert!(result.checksum_verified);
        assert_eq!(*operations.borrow(), ["publish", "discard"]);
        assert!(result.recovery.is_none());
    }
}

#[tokio::test]
async fn source_changed_after_staging_discards_the_stage_before_publication() {
    let (source, mut result, stage, mut wire) = regular_copy();
    let operations = stage.operations.clone();
    wire.stats.push_back(Ok(regular(30)));
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert_eq!(*operations.borrow(), ["discard"]);
    assert!(result.recovery.is_none());
}

#[tokio::test]
async fn lost_copy_data_reply_is_recorded_as_an_unresolved_stage_write() {
    let (source, mut result, _, mut wire) = regular_copy();
    wire.upload = Some(Err(SftpStageFailure {
        path: STAGE.into(),
        writer: SftpWriterState::Closed,
        acknowledged_bytes: 13,
        error: SftpMutation::OutcomeUnknown {
            operation: "SFTP copy-data",
            error: io::ErrorKind::ConnectionReset.into(),
        },
    }));
    let mut job = Job::new(false, |_| Decision::Replace);
    let error = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap_err();
    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    assert_eq!(wire.remote_streamed, Some(false));
    let evidence = evidence(&result);
    assert_eq!(evidence.phase, SftpRecoveryPhase::StageWrite);
    assert_eq!(evidence.acknowledged_bytes, 13);
    assert_eq!(evidence.stage, Some(OperationPath::Sftp(remote(STAGE))));
}

#[tokio::test]
async fn remote_link_copy_uses_exact_target_without_invoking_file_copy() {
    let target = b"./missing-\xff".as_slice();
    let mut expected = regular(target.len());
    expected.permissions = Some(0o120777);
    let mut source = Item::remote(&remote(SAME_SOURCE), expected.clone());
    source.link_target = Some(target.into());
    let mut result = result(Path::new("unused"), true, EntryKind::Link);
    result.source = source.path.clone();
    let mut wire = Wire::default();
    wire.stats
        .extend([Ok(expected.clone()), Ok(expected.clone())]);
    wire.links.extend([Ok(target.into()), Ok(target.into())]);
    let mut stage = StageHandle::new(expected);
    stage.publication = Ok(false);
    let operations = stage.operations.clone();
    wire.upload = Some(Ok(stage));
    let mut job = Job::new(false, |_| Decision::Replace);

    let copy = copy_leaf(
        &mut job,
        &mut wire,
        &source,
        &remote(REMOTE),
        (None, false),
        &mut result,
    )
    .await
    .unwrap();

    assert_eq!(copy.link_target.as_ref().unwrap().as_bytes(), target);
    assert_eq!(wire.link_uploaded.as_deref(), Some(target));
    assert_eq!(wire.remote_streamed, None);
    assert_eq!(result.bytes, 0);
    assert_eq!(*operations.borrow(), ["create", "publish"]);
}
