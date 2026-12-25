use super::*;
use peer::*;

mod boundaries;
pub(crate) mod peer;
mod windows_timestamps;

fn options(checksum: bool) -> SftpStageOptions {
    SftpStageOptions {
        checksum,
        mode: Some(0o640),
        times: Some((5, 7)),
    }
}

async fn stage(
    session: &Session,
    streamed: bool,
    checksum: bool,
) -> Result<SftpStage<'_>, SftpStageFailure> {
    session
        .stage_sftp_copy(
            SOURCE,
            &source_attrs(CONTENT.len() as u64),
            (FINAL, &private_sibling(FINAL).unwrap()),
            options(checksum),
            streamed,
            (None, None),
        )
        .await
}

fn assert_stage_receipt(failure: &SftpStageFailure, state: &State, removed: bool) {
    assert_eq!(failure.stage_removed, removed);
    let path = if removed {
        assert!(state.stage.is_none());
        state.removed_stage.as_ref()
    } else {
        assert!(state.removed_stage.is_none());
        state.stage.as_ref()
    };
    assert_eq!(path, Some(&failure.path));
}

#[tokio::test]
async fn timestamp_only_stage_metadata_preserves_the_regular_file_mode() {
    let (session, state, peer) = start(State::default()).await;
    let stage = session
        .stage_sftp_destination(
            FINAL,
            CONTENT,
            CONTENT.len() as u64,
            SftpStageOptions {
                times: Some((5, 7)),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    let attrs = stage.attributes();
    assert!(stage.verification().metadata_supported);
    assert_eq!((attrs.atime, attrs.mtime), (Some(5), Some(7)));
    assert_eq!(attrs.file_type(), FileType::File);
    assert_eq!(attrs.permissions, Some(0o100600));
    assert_eq!(attrs.size, Some(CONTENT.len() as u64));
    assert_eq!(state.lock().unwrap().bytes, CONTENT);
    finish(session, peer).await;
}

#[tokio::test]
async fn each_route_uses_one_channel_and_independently_rereads_both_files() {
    for streamed in [false, true] {
        let (session, state, peer) = start(State::default()).await;
        let stage = stage(&session, streamed, true).await.unwrap();
        assert!(stage.verification().checksum_verified);
        assert!(stage.verification().metadata_supported);
        assert_eq!(stage.attributes().mtime, Some(7));
        assert_eq!(stage.attributes().permissions, Some(0o100640));
        {
            let state = state.lock().unwrap();
            assert_eq!(state.stage.as_ref().unwrap().as_bytes(), stage.path());
            assert_eq!(state.subsystems, 1);
            assert_eq!(state.opens, 2);
            assert_eq!(state.closes.len(), 2);
            assert_eq!(state.bytes, CONTENT);
            let per_file = CONTENT.len().div_ceil(3);
            assert_eq!(state.writes, usize::from(streamed));
            assert_eq!(
                state.copies,
                if streamed {
                    vec![]
                } else {
                    vec![(0, CONTENT.len() as u64)]
                }
            );
            assert_eq!(
                state
                    .reads
                    .iter()
                    .filter(|(h, _, _)| h.as_bytes() == SOURCE_HANDLE)
                    .count(),
                per_file * (1 + usize::from(streamed))
            );
            assert_eq!(
                state
                    .reads
                    .iter()
                    .filter(|(h, _, _)| h.as_bytes() == STAGE_HANDLE)
                    .count(),
                per_file
            );
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn win32_read_handle_mode_does_not_block_streamed_copy() {
    let (mut session, state, peer) = start(State {
        fault: Fault::SourceHandleMode,
        ..Default::default()
    })
    .await;
    session.server_software = std::sync::Arc::new(std::sync::OnceLock::from(Some(
        "OpenSSH_for_Windows_10.4".into(),
    )));
    let staged = session
        .stage_sftp_copy(
            WIN32_SOURCE,
            &source_attrs(CONTENT.len() as u64),
            (WIN32_FINAL, &private_sibling(WIN32_FINAL).unwrap()),
            options(true),
            true,
            (None, None),
        )
        .await
        .unwrap();
    assert!(staged.verification().checksum_verified);
    assert_eq!(state.lock().unwrap().bytes, CONTENT);
    finish(session, peer).await;
}

#[tokio::test]
async fn unsupported_or_rejected_copy_data_never_streams() {
    for (revision, fault) in [
        (None, Fault::None),
        (Some("2"), Fault::None),
        (Some("1"), Fault::CopyRejected),
    ] {
        let fixture = State {
            revision,
            fault,
            ..Default::default()
        };
        let sent = revision == Some("1");
        let (session, state, peer) = start(fixture).await;
        let Err(failure) = stage(&session, false, false).await else {
            panic!("unqualified copy unexpectedly succeeded");
        };
        assert!(matches!(&failure.error, SftpMutation::Failed(error)
            if error.kind() == io::ErrorKind::Unsupported));
        assert_eq!(
            failure.writer,
            if sent {
                SftpWriterState::Closed
            } else {
                SftpWriterState::Absent
            }
        );
        assert_eq!(failure.acknowledged_bytes, 0);
        {
            let state = state.lock().unwrap();
            assert_eq!(state.opens, if sent { 2 } else { 0 });
            assert_eq!(state.copies.len(), usize::from(sent));
            assert!(state.reads.is_empty());
            assert_eq!(state.writes, 0);
        }
        finish(session, peer).await;
    }
}

#[tokio::test]
async fn explicit_streaming_on_an_extension_free_channel_reports_metadata_limits() {
    let fixture = State {
        revision: None,
        fault: Fault::MetadataUnsupported,
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let stage = stage(&session, true, false).await.unwrap();
    assert!(!stage.verification().metadata_supported);
    assert!(!stage.verification().checksum_verified);
    assert_eq!(stage.attributes().mtime, None);
    {
        let state = state.lock().unwrap();
        assert_eq!(state.opens, 2);
        assert!(state.copies.is_empty());
        assert_eq!(state.bytes, CONTENT);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn stage_uses_path_mode_for_requested_metadata() {
    let (session, state, peer) = start(State {
        fault: Fault::StageHandleMode,
        ..Default::default()
    })
    .await;
    let stage = stage(&session, true, false).await.unwrap();
    assert!(stage.verification().metadata_supported);
    assert_eq!(stage.attributes().permissions, Some(0o100640));
    assert_eq!(stage.attributes().size, Some(CONTENT.len() as u64));
    assert_eq!(state.lock().unwrap().bytes, CONTENT);
    finish(session, peer).await;
}

#[tokio::test]
async fn truncation_short_copy_checksum_mismatch_and_changed_source_prevent_staging() {
    for (fault, streamed, checksum, bytes, kind) in [
        (
            Fault::Truncated,
            true,
            false,
            0,
            io::ErrorKind::UnexpectedEof,
        ),
        (
            Fault::ShortCopy,
            false,
            false,
            CONTENT.len() as u64,
            io::ErrorKind::InvalidInput,
        ),
        (
            Fault::Corrupt,
            false,
            true,
            CONTENT.len() as u64,
            io::ErrorKind::InvalidInput,
        ),
        (
            Fault::Changed,
            false,
            false,
            CONTENT.len() as u64,
            io::ErrorKind::InvalidInput,
        ),
        (
            Fault::Changed,
            true,
            false,
            CONTENT.len() as u64,
            io::ErrorKind::InvalidInput,
        ),
    ] {
        assert_rejected_stage(fault, streamed, checksum, bytes, kind).await;
    }
}

async fn assert_rejected_stage(
    fault: Fault,
    streamed: bool,
    checksum: bool,
    bytes: u64,
    kind: io::ErrorKind,
) {
    let fixture = State {
        fault,
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let Err(failure) = stage(&session, streamed, checksum).await else {
        panic!("invalid copy unexpectedly succeeded");
    };
    assert!(matches!(&failure.error, SftpMutation::Failed(error) if error.kind() == kind));
    assert_eq!(failure.writer, SftpWriterState::Closed);
    assert_eq!(failure.acknowledged_bytes, bytes);
    {
        let state = state.lock().unwrap();
        assert_stage_receipt(&failure, &state, !matches!(fault, Fault::ShortCopy));
        assert_eq!(state.closes.len(), 2);
        assert_eq!(state.copies.len(), usize::from(!streamed));
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn unexpected_copy_reply_preserves_unknown_outcome_without_retrying() {
    let fixture = State {
        fault: Fault::CopyUnknown,
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let Err(failure) = stage(&session, false, false).await else {
        panic!("unexpected copy reply accepted");
    };
    assert!(matches!(
        failure.error,
        SftpMutation::OutcomeUnknown {
            operation: SftpRequest::CopyData,
            ..
        }
    ));
    assert_eq!(failure.acknowledged_bytes, 0);
    {
        let state = state.lock().unwrap();
        assert_eq!(failure.path, *state.stage.as_ref().unwrap());
        assert_eq!(state.bytes, CONTENT);
        assert_eq!(state.copies.len(), 1);
        assert!(state.reads.is_empty());
        assert_eq!(state.writes, 0);
    }
    finish(session, peer).await;
}

#[tokio::test]
async fn cancellation_drains_the_copy_block_without_sending_another() {
    let (cancel, cancelled) = oneshot::channel();
    let fixture = State {
        size: COPY_BLOCK + 1,
        cancel_on_copy: Some(cancel),
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let Err(failure) = session
        .stage_sftp_copy(
            SOURCE,
            &source_attrs(COPY_BLOCK + 1),
            (FINAL, &private_sibling(FINAL).unwrap()),
            options(false),
            false,
            (Some(cancelled), None),
        )
        .await
    else {
        panic!("cancelled staging unexpectedly succeeded");
    };
    assert!(matches!(&failure.error, SftpMutation::Failed(error)
        if error.kind() == io::ErrorKind::Interrupted));
    assert_eq!(failure.acknowledged_bytes, COPY_BLOCK);
    assert_eq!(failure.writer, SftpWriterState::Closed);
    assert_eq!(state.lock().unwrap().copies, [(0, COPY_BLOCK)]);
    finish(session, peer).await;
}

#[tokio::test]
async fn empty_server_copy_does_not_send_the_to_eof_command() {
    let fixture = State {
        size: 0,
        ..Default::default()
    };
    let (session, state, peer) = start(fixture).await;
    let stage = session
        .stage_sftp_copy(
            SOURCE,
            &source_attrs(0),
            (FINAL, &private_sibling(FINAL).unwrap()),
            options(false),
            false,
            (None, None),
        )
        .await
        .unwrap();
    assert_eq!(stage.attributes().size, Some(0));
    assert!(state.lock().unwrap().copies.is_empty());
    finish(session, peer).await;
}

mod relay;
