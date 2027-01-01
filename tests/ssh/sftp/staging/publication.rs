use super::*;

#[tokio::test]
async fn cancelled_rename_is_unknown_even_if_the_server_already_published() {
    let (started, entered) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let (cancel, cancelled) = oneshot::channel();
    let (peer, state, _events) = start([None, Some(Failure::HoldRename(started, held))]).await;
    state.lock().unwrap().destination = b"old".to_vec();
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let stage = session
        .stage_sftp_destination(FINAL, &b"new"[..], 3, Default::default(), None)
        .await
        .unwrap();
    let (result, ()) = timeout(LIMIT, async {
        tokio::join!(
            stage.commit(FINAL, SftpCommit::Replace, Some(cancelled)),
            async {
                entered.await.unwrap();
                cancel.send(()).unwrap();
            }
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(SftpMutation::OutcomeUnknown {
            operation: SftpRequest::Replace,
            ..
        })
    ));
    assert_eq!(state.lock().unwrap().destination, b"new");
    assert_eq!(state.lock().unwrap().standard_renames, 0);
    let _ = release.send(());
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn publication_prefers_hardlink_and_falls_back_after_unsupported() {
    for (behavior, retained) in [
        (Some(Failure::Publish), true),
        (Some(Failure::UnsupportedLink), false),
        (None, false),
    ] {
        let (peer, state, _events) = start([None, behavior]).await;
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
        let receipt = stage
            .publish(FINAL, SftpCommit::Publish, None)
            .await
            .unwrap();
        assert_eq!(receipt.remaining_stage.is_some(), retained);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.standard_renames, usize::from(!retained));
            assert_eq!(state.destination, b"new");
            assert_eq!(state.writes, if retained { b"new".as_slice() } else { b"" });
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn publication_preserves_data_on_conflict_or_inconclusive_check() {
    for (behavior, deny_stat, previous, expected, occupant) in [
        (
            Some(Failure::Publish),
            false,
            b"old".as_slice(),
            ErrorKind::AlreadyExists,
            b"old".as_slice(),
        ),
        (
            None,
            true,
            b"".as_slice(),
            ErrorKind::PermissionDenied,
            b"".as_slice(),
        ),
        (
            Some(Failure::DeniedLink),
            false,
            b"".as_slice(),
            ErrorKind::PermissionDenied,
            b"".as_slice(),
        ),
        (
            Some(Failure::UnsupportedLinkWithCollision),
            false,
            b"".as_slice(),
            ErrorKind::AlreadyExists,
            b"contender".as_slice(),
        ),
    ] {
        check_failed_publication(behavior, deny_stat, previous, expected, occupant).await;
    }
}

async fn check_failed_publication(
    behavior: Option<Failure>,
    deny_stat: bool,
    previous: &[u8],
    expected: ErrorKind,
    occupant: &[u8],
) {
    let (peer, state, _events) = start([None, behavior]).await;
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let stage = session.stage_sftp(STAGE, b"new", None).await.unwrap();
    {
        let mut state = state.lock().unwrap();
        state.destination = previous.to_vec();
        state.deny_destination_stat = deny_stat;
    }
    let Err(failure) = stage.publish(FINAL, SftpCommit::Publish, None).await else {
        panic!("unexpected publication");
    };
    assert_eq!(failure.stage.as_bytes(), STAGE);
    assert_eq!(failure.destination.as_bytes(), FINAL);
    assert_eq!(failure.verified_bytes, 3);
    assert!(matches!(failure.error, SftpMutation::Failed(error) if error.kind() == expected));
    {
        let state = state.lock().unwrap();
        assert_eq!(state.standard_renames, 0);
        assert_eq!(state.destination, occupant);
        assert_eq!(state.writes, b"new");
    }
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn approved_replacement_falls_back_but_changed_destination_prevents_rename() {
    for changed in [false, true] {
        let (peer, state, _events) = start([None, Some(Failure::UnsupportedReplace)]).await;
        state.lock().unwrap().destination = b"old".to_vec();
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let stage = session
            .stage_sftp_destination(FINAL, &b"new"[..], 3, Default::default(), None)
            .await
            .unwrap();
        if changed {
            state.lock().unwrap().destination = b"contender".to_vec();
        }
        let result = stage.commit(FINAL, SftpCommit::Replace, None).await;
        {
            let state = state.lock().unwrap();
            if changed {
                assert!(
                    matches!(result, Err(SftpMutation::Failed(error)) if error.kind() == ErrorKind::InvalidInput)
                );
                assert_eq!(state.standard_renames, 0);
                assert_eq!(state.destination, b"contender");
                assert_eq!(state.writes, b"new");
            } else {
                result.unwrap();
                assert_eq!(state.standard_renames, 1);
                assert_eq!(state.destination, b"new");
            }
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

#[tokio::test]
async fn fallback_rechecks_parents_after_extension_rejection() {
    let (peer, state, _events) =
        start([None, Some(Failure::UnsupportedReplaceWithChangedParent)]).await;
    state.lock().unwrap().destination = b"old".to_vec();
    let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
    let stage = session
        .stage_sftp_destination(FINAL, &b"new"[..], 3, Default::default(), None)
        .await
        .unwrap();
    let result = stage.commit(FINAL, SftpCommit::Replace, None).await;
    assert!(matches!(result, Err(SftpMutation::Failed(error))
        if error.kind() == ErrorKind::InvalidInput));
    {
        let state = state.lock().unwrap();
        assert!(state.parent_replaced);
        assert_eq!(state.standard_renames, 0);
        assert_eq!(state.destination, b"old");
        assert_eq!(state.writes, b"new");
    }
    session.disconnect().await.unwrap();
    peer.server_finished().await.unwrap();
}

#[tokio::test]
async fn discard_removes_only_a_still_verified_private_stage() {
    for changed in [false, true] {
        let (peer, state, _events) = start([None, Some(Failure::DiscardOwnedStage)]).await;
        state.lock().unwrap().destination = b"sentinel".to_vec();
        let session = peer.connect(Credentials::Password(PASSWORD)).await.unwrap();
        let stage = session
            .stage_sftp_destination(FINAL, &b"new"[..], 3, Default::default(), None)
            .await
            .unwrap();
        if changed {
            state.lock().unwrap().stage_mtime = Some(7);
        }
        let result = stage.discard(None).await;
        {
            let state = state.lock().unwrap();
            if changed {
                assert!(matches!(result, Err(SftpMutation::Failed(error))
                    if error.kind() == ErrorKind::InvalidInput));
                assert_eq!(state.writes, b"new");
            } else {
                result.unwrap();
                assert!(state.writes.is_empty());
            }
            assert_eq!(state.remove_requests, usize::from(!changed));
            assert_eq!(state.private_stage.is_some(), changed);
            assert_eq!(state.destination, b"sentinel");
        }
        session.disconnect().await.unwrap();
        peer.server_finished().await.unwrap();
    }
}

impl Fixture {
    pub(super) fn publish(&self, id: u32, data: Vec<u8>) -> Result<Packet, sftp::StatusReply> {
        let link: HardlinkExtension = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(link.oldpath.as_bytes(), STAGE);
        assert_eq!(link.newpath.as_bytes(), FINAL);
        let mut state = self.state.lock().unwrap();
        match self.failure {
            Some(Failure::UnsupportedLink) => return Err(StatusCode::OpUnsupported.into()),
            Some(Failure::UnsupportedLinkWithCollision) => {
                state.destination = b"contender".to_vec();
                return Err(StatusCode::OpUnsupported.into());
            }
            Some(Failure::DeniedLink) => return Err(StatusCode::PermissionDenied.into()),
            _ => {}
        }
        if state.destination.is_empty() {
            state.destination = state.writes.clone();
            Ok(ok(id).into())
        } else {
            Err(StatusCode::Failure.into())
        }
    }

    pub(super) async fn replace(
        &mut self,
        id: u32,
        data: Vec<u8>,
    ) -> Result<Packet, sftp::StatusReply> {
        let rename: PosixRenameExtension = de::from_bytes(&mut data.into()).unwrap();
        assert_eq!(
            self.state.lock().unwrap().private_stage.as_ref(),
            Some(&rename.oldpath)
        );
        assert_eq!(rename.newpath.as_bytes(), FINAL);
        if matches!(
            self.failure,
            Some(Failure::UnsupportedReplaceWithChangedParent)
        ) {
            self.state.lock().unwrap().parent_replaced = true;
            return Err(StatusCode::OpUnsupported.into());
        }
        if matches!(self.failure, Some(Failure::UnsupportedReplace)) {
            return Err(StatusCode::OpUnsupported.into());
        }
        let Some(Failure::HoldRename(entered, release)) = self.failure.take() else {
            panic!("unexpected rename");
        };
        {
            let mut state = self.state.lock().unwrap();
            state.destination = std::mem::take(&mut state.writes);
        }
        entered.send(()).unwrap();
        let _ = release.await;
        Ok(ok(id).into())
    }
}
