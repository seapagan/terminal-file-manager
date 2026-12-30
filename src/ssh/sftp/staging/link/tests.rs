use super::*;
use peer::*;

mod peer;

#[tokio::test]
async fn advertised_link_first_order_overrides_the_peer_banner() {
    let (session, state, peer) = ssh(
        State {
            advertise_link_first: true,
            ..Default::default()
        },
        true,
    )
    .await;
    let stage = session
        .stage_sftp_link(FINAL, STAGE, TARGET, None)
        .await
        .unwrap();
    assert_eq!(stage.path(), STAGE);
    {
        let state = state.lock().unwrap();
        assert_eq!(
            state.writes,
            [Mutation::Symlink(STAGE.into(), TARGET.into())]
        );
        assert_eq!(state.stage.as_ref().unwrap().as_bytes(), TARGET);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn guarded_link_publication_renames_the_link_with_a_fresh_absence_check() {
    let (session, state, peer) = ssh(State::default(), true).await;
    let stage = session
        .stage_sftp_link(FINAL, STAGE, TARGET, None)
        .await
        .unwrap();
    assert_eq!(stage.path(), STAGE);
    assert_eq!(stage.attributes().file_type(), FileType::Symlink);
    assert_eq!(stage.verification(), SftpVerification::default());
    let receipt = stage
        .publish(FINAL, SftpCommit::Publish, None)
        .await
        .unwrap();
    assert_eq!(receipt.destination.as_bytes(), FINAL);
    assert!(receipt.remaining_stage.is_none());
    {
        let state = state.lock().unwrap();
        assert_eq!(
            state.writes,
            [
                Mutation::Symlink(TARGET.into(), STAGE.into()),
                Mutation::Rename
            ]
        );
        assert_eq!(state.destination.as_ref().unwrap().as_bytes(), TARGET);
        assert!(state.stage.is_none());
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn order_or_preflight_refusal_sends_no_mutation() {
    for (fixture, known, kind) in [
        (State::default(), false, io::ErrorKind::Unsupported),
        (
            State {
                stage: Some(CHANGED.into()),
                ..Default::default()
            },
            true,
            io::ErrorKind::AlreadyExists,
        ),
        (
            State {
                deny_stage: true,
                ..Default::default()
            },
            true,
            io::ErrorKind::PermissionDenied,
        ),
        (
            State {
                deny_destination: true,
                ..Default::default()
            },
            true,
            io::ErrorKind::PermissionDenied,
        ),
    ] {
        let denied = match (fixture.deny_stage, fixture.deny_destination) {
            (true, _) => Some(STAGE),
            (_, true) => Some(FINAL),
            _ => None,
        };
        let (session, state, peer) = ssh(fixture, known).await;
        let Err(failure) = session.stage_sftp_link(FINAL, STAGE, TARGET, None).await else {
            panic!("SFTP link staging unexpectedly succeeded");
        };
        assert_eq!(failure.path.as_bytes(), STAGE);
        assert_eq!(failure.writer, SftpWriterState::Absent);
        assert_preflight_error(failure.error, kind, denied);
        assert!(state.lock().unwrap().writes.is_empty());
        finish(session, peer).await;
    }
}

fn assert_preflight_error(error: SftpMutation, kind: io::ErrorKind, denied: Option<&[u8]>) {
    let SftpMutation::Failed(error) = error else {
        panic!("expected a definite staging failure");
    };
    assert_eq!(error.kind(), kind);
    if let Some(path) = denied {
        let lookup = format!("LSTAT {:?}", SftpString::from(path));
        assert!(error.to_string().contains(&lookup), "{error}");
    }
}

#[tokio::test]
async fn creation_receipt_distinguishes_rejection_uncertainty_and_failed_verification() {
    for (reply, unreadable, writer, operation) in [
        (
            Some(StatusCode::OpUnsupported),
            false,
            SftpWriterState::Absent,
            None,
        ),
        (
            Some(StatusCode::ConnectionLost),
            false,
            SftpWriterState::CreateUnconfirmed,
            Some(SftpRequest::Symlink),
        ),
        (None, true, SftpWriterState::LinkCreated, None),
    ] {
        let (session, state, peer) = ssh(
            State {
                create_error: reply,
                unreadable_link: unreadable,
                ..Default::default()
            },
            true,
        )
        .await;
        let Err(failure) = session.stage_sftp_link(FINAL, STAGE, TARGET, None).await else {
            panic!("SFTP link staging unexpectedly succeeded");
        };
        assert_eq!(failure.path.as_bytes(), STAGE);
        assert_eq!(failure.writer, writer);
        assert_eq!(failure.acknowledged_bytes, 0);
        match operation {
            Some(expected) => assert!(
                matches!(failure.error, SftpMutation::OutcomeUnknown { operation, .. } if operation == expected)
            ),
            None => assert!(matches!(failure.error, SftpMutation::Failed(_))),
        }
        {
            let state = state.lock().unwrap();
            assert_eq!(
                state.writes,
                [Mutation::Symlink(TARGET.into(), STAGE.into())]
            );
            assert_eq!(state.stage.is_some(), writer != SftpWriterState::Absent);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn post_create_link_inspection_failure_keeps_creation_and_exact_stage() {
    use crate::operations::{OperationPath, SftpPath, SftpRecovery, SftpRecoveryPhase};
    use crate::ssh::SftpRequestIssue;
    for deny_created_stage in [true, false] {
        let (session, state, peer) = ssh(
            State {
                deny_created_stage,
                unreadable_link: !deny_created_stage,
                ..Default::default()
            },
            true,
        )
        .await;
        let Err(failure) = session.stage_sftp_link(FINAL, STAGE, TARGET, None).await else {
            panic!("inspection unexpectedly succeeded");
        };
        let endpoint = session.direct_endpoint().unwrap();
        let path =
            |raw| SftpPath::new(endpoint.clone(), session.filesystem_identity(), raw).unwrap();
        let recovery = SftpRecovery::from_stage_failure(&path(FINAL), &failure)
            .unwrap()
            .unwrap();
        assert_eq!(recovery.phase, SftpRecoveryPhase::StageInspection);
        assert_eq!(
            recovery.last_acknowledged,
            Some(SftpRecoveryPhase::StageCreation)
        );
        assert_eq!(recovery.writer, SftpWriterState::LinkCreated);
        assert_eq!(recovery.stage, Some(OperationPath::Sftp(path(STAGE))));
        assert_eq!(
            recovery.receipt.last_acknowledged,
            Some(SftpRequest::Symlink)
        );
        assert_eq!(
            recovery.receipt.issues,
            [(
                SftpRequest::StageInspection,
                SftpRequestIssue::ObservationFailed
            )]
        );
        assert_eq!(
            state.lock().unwrap().writes,
            [Mutation::Symlink(TARGET.into(), STAGE.into())]
        );
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn publication_refuses_occupied_or_inconclusive_destinations() {
    for (deny, kind) in [
        (false, io::ErrorKind::AlreadyExists),
        (true, io::ErrorKind::PermissionDenied),
    ] {
        let (session, state, peer) = ssh(State::default(), true).await;
        let stage = session
            .stage_sftp_link(FINAL, STAGE, TARGET, None)
            .await
            .unwrap();
        {
            let mut state = state.lock().unwrap();
            state.destination = Some(CHANGED.into());
            state.deny_destination = deny;
        }
        let Err(failure) = stage.publish(FINAL, SftpCommit::Publish, None).await else {
            panic!("SFTP link publication unexpectedly succeeded");
        };
        assert_eq!(failure.stage.as_bytes(), STAGE);
        assert_eq!(failure.destination.as_bytes(), FINAL);
        assert_eq!(failure.verified_bytes, 0);
        assert!(matches!(failure.error, SftpMutation::Failed(error) if error.kind() == kind));
        {
            let state = state.lock().unwrap();
            assert_eq!(
                state.writes,
                [Mutation::Symlink(TARGET.into(), STAGE.into())]
            );
            assert_eq!(state.stage.as_ref().unwrap().as_bytes(), TARGET);
            assert_eq!(state.destination.as_ref().unwrap().as_bytes(), CHANGED);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn publication_and_discard_refuse_changed_link_target_with_equal_lstat() {
    for publish in [false, true] {
        let (session, state, peer) = ssh(State::default(), true).await;
        let stage = session
            .stage_sftp_link(FINAL, STAGE, TARGET, None)
            .await
            .unwrap();
        assert_eq!(TARGET.len(), CHANGED.len());
        state.lock().unwrap().stage = Some(CHANGED.into());
        let result = if publish {
            stage.commit(FINAL, SftpCommit::Publish, None).await
        } else {
            stage.discard(None).await
        };
        assert!(
            matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::InvalidInput)
        );
        {
            let state = state.lock().unwrap();
            assert_eq!(
                state.writes,
                [Mutation::Symlink(TARGET.into(), STAGE.into())]
            );
            assert_eq!(state.stage.as_ref().unwrap().as_bytes(), CHANGED);
            assert!(state.destination.is_none());
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn acknowledged_and_uncertain_discard_only_touch_the_stage() {
    for reply in [None, Some(StatusCode::ConnectionLost)] {
        let (session, state, peer) = ssh(
            State {
                destination: Some(CHANGED.into()),
                remove_error: reply,
                ..Default::default()
            },
            true,
        )
        .await;
        let stage = session
            .stage_sftp_link(FINAL, STAGE, TARGET, None)
            .await
            .unwrap();
        let result = stage.discard(None).await;
        if reply.is_none() {
            result.unwrap();
        } else {
            assert!(matches!(
                result,
                Err(SftpMutation::OutcomeUnknown {
                    operation: SftpRequest::StageRemove,
                    ..
                })
            ));
        }
        {
            let state = state.lock().unwrap();
            assert_eq!(
                state.writes,
                [
                    Mutation::Symlink(TARGET.into(), STAGE.into()),
                    Mutation::Remove
                ]
            );
            assert!(state.stage.is_none());
            assert_eq!(state.destination.as_ref().unwrap().as_bytes(), CHANGED);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn uncertain_link_rename_keeps_exact_operands_without_cleanup_authority() {
    let (session, state, peer) = ssh(
        State {
            rename_error: Some(StatusCode::ConnectionLost),
            ..Default::default()
        },
        true,
    )
    .await;
    let stage = session
        .stage_sftp_link(FINAL, STAGE, TARGET, None)
        .await
        .unwrap();
    let Err(rejection) = stage
        .publish_with_stage(FINAL, SftpCommit::Publish, None)
        .await
    else {
        panic!("Link publication unexpectedly acknowledged");
    };
    let (failure, retained) = *rejection;
    assert!(retained.is_none());
    assert_eq!(failure.stage.as_bytes(), STAGE);
    assert_eq!(failure.destination.as_bytes(), FINAL);
    assert_eq!(failure.verified_bytes, 0);
    assert!(matches!(
        failure.error,
        SftpMutation::OutcomeUnknown {
            operation: SftpRequest::Rename,
            ..
        }
    ));
    {
        let state = state.lock().unwrap();
        assert_eq!(
            state.writes,
            [
                Mutation::Symlink(TARGET.into(), STAGE.into()),
                Mutation::Rename
            ]
        );
        assert_eq!(state.destination.as_ref().unwrap().as_bytes(), TARGET);
        assert!(state.stage.is_none());
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn link_replacement_rechecks_exact_target_before_standard_fallback() {
    for (unsupported, changed) in [(false, false), (true, false), (true, true)] {
        let (session, state, peer) = ssh(
            State {
                destination: Some(CHANGED.into()),
                replace_unsupported: unsupported,
                retarget_on_replace: changed,
                ..Default::default()
            },
            true,
        )
        .await;
        let stage = session
            .stage_sftp_link(FINAL, STAGE, TARGET, None)
            .await
            .unwrap();
        let result = stage.commit(FINAL, SftpCommit::Replace, None).await;
        {
            let state = state.lock().unwrap();
            let mut requests = vec![
                Mutation::Symlink(TARGET.into(), STAGE.into()),
                Mutation::PosixRename,
            ];
            if unsupported && !changed {
                requests.push(Mutation::Rename);
            }
            assert_eq!(state.writes, requests);
            if changed {
                assert!(matches!(result, Err(SftpMutation::Failed(error))
                    if error.kind() == io::ErrorKind::InvalidInput));
                assert_eq!(state.stage.as_ref().unwrap().as_bytes(), CHANGED);
                assert_eq!(state.destination.as_ref().unwrap().as_bytes(), CHANGED);
            } else {
                result.unwrap();
                assert!(state.stage.is_none());
                assert_eq!(state.destination.as_ref().unwrap().as_bytes(), TARGET);
            }
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn link_staging_refuses_invalid_operands_without_a_mutation() {
    let (session, state, peer) = ssh(State::default(), true).await;
    for (stage, target) in [
        (FINAL, TARGET),
        (b"/other/private", TARGET),
        (STAGE, b""),
        (STAGE, b"target\0suffix"),
    ] {
        let Err(failure) = session.stage_sftp_link(FINAL, stage, target, None).await else {
            panic!("Invalid operands unexpectedly accepted");
        };
        assert_eq!(failure.path.as_bytes(), stage);
        assert_eq!(failure.writer, SftpWriterState::Absent);
        assert!(matches!(failure.error, SftpMutation::Failed(error)
            if error.kind() == io::ErrorKind::InvalidInput));
    }
    assert!(state.lock().unwrap().writes.is_empty());
    finish(session, peer).await;
}
