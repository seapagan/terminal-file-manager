use super::*;

async fn stage_upload(session: &Session) -> Result<SftpStage<'_>, SftpStageFailure> {
    session
        .stage_sftp_destination(
            WIN32_FINAL,
            CONTENT,
            CONTENT.len() as u64,
            SftpStageOptions {
                checksum: true,
                times: Some((5, 7)),
                ..Default::default()
            },
            None,
        )
        .await
}

async fn win32_peer(
    fault: Fault,
) -> (
    Session,
    std::sync::Arc<std::sync::Mutex<State>>,
    tokio::task::JoinHandle<()>,
) {
    let (mut session, state, peer) = start(State {
        fault,
        advertise_sync: true,
        ..Default::default()
    })
    .await;
    session.server_software = std::sync::Arc::new(std::sync::OnceLock::from(Some(
        "OpenSSH_for_Windows_10.4".into(),
    )));
    (session, state, peer)
}

#[tokio::test]
async fn win32_applies_timestamps_after_checksum_writer_close() {
    let (session, state, peer) = win32_peer(Fault::Win32MetadataSharing).await;
    let stage = stage_upload(&session).await.unwrap();
    let attrs = stage.attributes();
    assert_eq!((attrs.atime, attrs.mtime), (Some(5), Some(7)));
    assert_eq!(
        stage.verification(),
        SftpVerification {
            checksum_verified: true,
            metadata_supported: true,
            file_synced: true,
        }
    );
    {
        let state = state.lock().unwrap();
        assert_eq!(state.bytes, CONTENT);
        assert_eq!(state.opens, 2);
        assert_eq!(state.closes, [STAGE_HANDLE.into(), METADATA_HANDLE.into()]);
        assert_eq!(state.reads.len(), CONTENT.len().div_ceil(3));
        assert_eq!(state.syncs, 1);
        assert_eq!(state.metadata_requests, 1);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn win32_reopened_stage_reports_only_explicitly_unsupported_metadata() {
    let (session, state, peer) = win32_peer(Fault::MetadataUnsupported).await;
    let stage = stage_upload(&session).await.unwrap();
    assert!(stage.verification().checksum_verified);
    assert!(!stage.verification().metadata_supported);
    assert_eq!(stage.attributes().mtime, None);
    assert_eq!(state.lock().unwrap().bytes, CONTENT);
    finish(session, peer).await;
}

#[tokio::test]
async fn win32_reopened_stage_preserves_rejections_and_uncertainty() {
    for (fault, kind, removed) in [
        (
            Fault::MetadataDenied,
            Some(io::ErrorKind::PermissionDenied),
            true,
        ),
        (Fault::MetadataFailure, Some(io::ErrorKind::Other), true),
        (Fault::MetadataLost, None, false),
    ] {
        let (session, state, peer) = win32_peer(fault).await;
        let failure = stage_upload(&session).await.err().unwrap();
        match failure.error {
            SftpMutation::Failed(ref error) => assert_eq!(kind, Some(error.kind())),
            SftpMutation::OutcomeUnknown { operation, .. } => {
                assert_eq!(kind, None);
                assert_eq!(operation, SftpRequest::StageMetadata);
            }
        }
        {
            let state = state.lock().unwrap();
            assert_stage_receipt(&failure, &state, removed);
            assert_eq!(state.closes, [STAGE_HANDLE.into(), METADATA_HANDLE.into()]);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn win32_reopened_stage_rejects_a_different_handle_without_mutating_it() {
    let (session, state, peer) = win32_peer(Fault::ReopenedStageChanged).await;
    let failure = stage_upload(&session).await.err().unwrap();
    assert!(matches!(&failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::InvalidInput));
    {
        let state = state.lock().unwrap();
        assert_stage_receipt(&failure, &state, false);
        assert_eq!(state.metadata_requests, 0);
        assert_eq!(state.closes, [STAGE_HANDLE.into(), METADATA_HANDLE.into()]);
    }
    finish(session, peer).await;
}
