use super::*;

#[tokio::test]
async fn rejected_trash_write_and_lost_close_are_independent() {
    let (result, state) = run(Fault::DeniedWriteLostClose).await;
    let failure = result.unwrap_err();
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::PermissionDenied));
    assert!(failure.metadata_may_remain);
    assert_eq!(failure.writer, SftpWriterState::CloseUnconfirmed);
    assert_eq!(failure.receipt.last_acknowledged, Some(SftpRequest::Open));
    assert_eq!(
        failure.receipt.issues,
        [(SftpRequest::Close, SftpRequestIssue::Unresolved)]
    );
    assert_eq!(
        failure.receipt.writes(),
        [SftpWriteRange {
            offset: 0,
            length: CONTENT.len() as u64,
            issue: Some(SftpRequestIssue::Rejected),
        }]
    );
    assert!(state.metadata.is_some());
    assert!(!state.commands.contains(&"rename"));
    assert!(!state.commands.contains(&"remove"));
}

#[tokio::test]
async fn trash_holds_metadata_evidence_for_unacknowledged_writer_requests() {
    for (fault, writer, bytes, operation) in [
        (
            Fault::LostOpen,
            SftpWriterState::CreateUnconfirmed,
            0,
            SftpRequest::Open,
        ),
        (
            Fault::LostWrite,
            SftpWriterState::Closed,
            0,
            SftpRequest::Write,
        ),
        (
            Fault::LostClose,
            SftpWriterState::CloseUnconfirmed,
            CONTENT.len() as u64,
            SftpRequest::Close,
        ),
    ] {
        let (result, state) = run(fault).await;
        let failure = result.unwrap_err();
        assert_eq!(failure.phase, SftpTrashPhase::Metadata);
        assert_eq!(failure.writer, writer);
        assert_eq!(failure.acknowledged_bytes, bytes);
        assert!(failure.metadata_may_remain);
        assert!(
            matches!(failure.error, SftpMutation::OutcomeUnknown { operation: actual, .. } if actual == operation)
        );
        assert!(state.metadata.is_some());
        assert!(!state.commands.contains(&"rename"));
        assert!(!state.commands.contains(&"remove"));
    }
}

#[tokio::test]
async fn trash_leaves_metadata_and_source_if_reservation_or_ancestor_changes() {
    for fault in [Fault::WrongBytes, Fault::ChangedInfoParent] {
        let (result, state) = run(fault).await;
        assert!(result.unwrap_err().metadata_may_remain);
        assert!(!state.moved);
        assert!(state.metadata.is_some());
        assert!(!state.commands.contains(&"remove"));
        assert!(!state.commands.contains(&"rename"));
    }
}

#[tokio::test]
async fn trash_refuses_foreign_or_substituted_metadata_before_rename() {
    for (fault, reason) in [
        (
            Fault::ForeignMetadataOwner,
            "not a private owned regular file",
        ),
        (
            Fault::ChangedMetadataAttrs,
            "differs from the exclusive reservation",
        ),
    ] {
        let (result, state) = run(fault).await;
        let failure = result.unwrap_err();
        assert_eq!(failure.phase, SftpTrashPhase::Metadata);
        assert!(failure.metadata_may_remain);
        let SftpMutation::Failed(error) = failure.error else {
            panic!("expected a definite refusal for {fault:?}");
        };
        assert!(error.to_string().contains(reason), "{fault:?}: {error}");
        assert!(!state.moved);
        assert_eq!(state.metadata.as_deref(), Some(CONTENT));
        assert!(!state.commands.contains(&"rename"));
        assert!(!state.commands.contains(&"remove"));
    }
}

#[tokio::test]
async fn trash_removes_only_its_owned_metadata_after_definite_rejection_and_fresh_guards() {
    for fault in [
        Fault::DeniedRename,
        Fault::DeniedRenameSourceChanged,
        Fault::DeniedRenamePayloadInaccessible,
        Fault::LostRemove,
    ] {
        let (result, state) = run(fault).await;
        let removes = matches!(fault, Fault::DeniedRename | Fault::LostRemove);
        let failure = result.unwrap_err();
        assert!(!state.moved);
        assert!(state.commands.contains(&"rename"));
        assert_eq!(state.commands.contains(&"remove"), removes);
        assert_eq!(state.metadata.is_none(), removes);
        assert_eq!(failure.metadata_may_remain, fault != Fault::DeniedRename);
        assert_eq!(
            matches!(failure.error, SftpMutation::OutcomeUnknown { .. }),
            fault == Fault::LostRemove
        );
    }
}

#[tokio::test]
async fn trash_preserves_the_reservation_if_a_payload_appears_during_rename() {
    let (result, state) = run(Fault::LatePayloadCollision).await;
    let failure = result.unwrap_err();
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::AlreadyExists));
    assert_eq!(failure.phase, SftpTrashPhase::Cleanup);
    assert!(failure.metadata_may_remain);
    assert!(!state.moved);
    assert_eq!(state.metadata.as_deref(), Some(CONTENT));
    assert!(!state.commands.contains(&"remove"));
}

#[tokio::test]
async fn trash_never_cleans_up_after_lost_rename_ack_or_unverified_payload() {
    for (fault, phase) in [
        (Fault::LostRename, SftpTrashPhase::Rename),
        (Fault::WrongMovedLink, SftpTrashPhase::Verify),
        (Fault::WrongMovedAttributes, SftpTrashPhase::Verify),
        (Fault::DeniedMovedRead, SftpTrashPhase::Verify),
    ] {
        let (result, state) = run(fault).await;
        let failure = result.unwrap_err();
        assert_eq!(failure.phase, phase);
        assert!(matches!(failure.error, SftpMutation::OutcomeUnknown { .. }));
        assert!(failure.metadata_may_remain);
        assert!(state.moved);
        assert_eq!(state.metadata.as_deref(), Some(CONTENT));
        assert_eq!(
            state.commands.iter().filter(|&&op| op == "rename").count(),
            1
        );
        assert!(!state.commands.contains(&"remove"));
    }
}

#[tokio::test]
async fn trash_removes_only_metadata_it_exclusively_opened_and_closed() {
    for (fault, writer, removed) in [
        (Fault::DeniedOpen, SftpWriterState::Absent, false),
        (Fault::DeniedWrite, SftpWriterState::Closed, true),
    ] {
        let (result, state) = run(fault).await;
        let failure = result.unwrap_err();
        assert!(matches!(failure.error, SftpMutation::Failed(error)
            if error.kind() == io::ErrorKind::PermissionDenied));
        assert_eq!(failure.phase, SftpTrashPhase::Metadata);
        assert_eq!(failure.writer, writer);
        assert_eq!(failure.acknowledged_bytes, 0);
        assert!(!failure.metadata_may_remain);
        assert_eq!(state.metadata, None);
        assert!(!state.commands.contains(&"rename"));
        assert_eq!(state.commands.contains(&"remove"), removed);
    }
}

#[tokio::test]
async fn trash_records_definite_cleanup_refusal_and_keeps_the_metadata_for_recovery() {
    let (result, state) = run(Fault::DeniedRemove).await;
    let failure = result.unwrap_err();
    assert!(matches!(failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::PermissionDenied));
    assert_eq!(failure.phase, SftpTrashPhase::Cleanup);
    assert!(failure.metadata_may_remain);
    assert_eq!(state.metadata.as_deref(), Some(CONTENT));
    assert!(state.commands.contains(&"remove"));
    assert!(!state.moved);
}
