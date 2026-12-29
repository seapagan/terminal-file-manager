use super::*;
use crate::ssh::test_sftp;

#[tokio::test]
async fn reciprocal_relay_stages_use_one_channel_per_endpoint_and_verify_both_payloads() {
    let (left_wire, left_state) = adapter_peer(State::default());
    let (right_wire, right_state) = adapter_peer(State::default());
    let (left, left_peer) = test_sftp::connect(left_wire).await;
    let (right, right_peer) = test_sftp::connect(right_wire).await;
    assert_eq!(left.usable_session_slots(), 1);
    assert_eq!(right.usable_session_slots(), 1);
    let expected = source_attrs(CONTENT.len() as u64);
    let stage_path = private_sibling(FINAL).unwrap();

    let (left_stage, right_stage) = timeout(CONNECT_TIMEOUT, async {
        tokio::join!(
            left.stage_sftp_relay(
                (&right, SOURCE, &expected),
                (FINAL, &stage_path),
                options(true),
                (None, None)
            ),
            right.stage_sftp_relay(
                (&left, SOURCE, &expected),
                (FINAL, &stage_path),
                options(true),
                (None, None)
            )
        )
    })
    .await
    .expect("reciprocal relays must not deadlock");

    for (stage, fixture) in [(left_stage, left_state), (right_stage, right_state)] {
        let stage = stage.unwrap();
        assert!(stage.verification().checksum_verified);
        assert_eq!(stage.attributes().size, Some(CONTENT.len() as u64));
        let state = fixture.lock().unwrap();
        assert_eq!(state.bytes, CONTENT);
        assert!(!state.reads.is_empty());
        assert!(state.copies.is_empty());
    }
    test_sftp::finish(left, left_peer).await;
    test_sftp::finish(right, right_peer).await;
}

#[tokio::test]
async fn relay_read_denial_and_lost_write_keep_distinct_destination_receipts() {
    for (source_fault, destination_fault, uncertain) in [
        (Fault::ReadDenied, Fault::None, false),
        (Fault::None, Fault::WriteLost, true),
    ] {
        let (reader, _) = adapter_peer(State {
            fault: source_fault,
            ..Default::default()
        });
        let (writer, evidence) = adapter_peer(State {
            fault: destination_fault,
            ..Default::default()
        });
        let (source, source_peer) = test_sftp::connect(reader).await;
        let (destination, destination_peer) = test_sftp::connect(writer).await;
        let expected = source_attrs(CONTENT.len() as u64);

        let Err(failure) = destination
            .stage_sftp_relay(
                (&source, SOURCE, &expected),
                (FINAL, &private_sibling(FINAL).unwrap()),
                options(false),
                (None, None),
            )
            .await
        else {
            panic!("faulted relay returned a verified stage");
        };
        assert_eq!(
            matches!(failure.error, SftpMutation::OutcomeUnknown { .. }),
            uncertain
        );
        assert_eq!(failure.acknowledged_bytes, 0);
        {
            let state = evidence.lock().unwrap();
            assert_stage_receipt(&failure, &state, !uncertain);
            assert_eq!(state.writes, usize::from(uncertain));
        }
        test_sftp::finish(source, source_peer).await;
        test_sftp::finish(destination, destination_peer).await;
    }
}

#[tokio::test]
async fn relay_refuses_cancelled_and_unqualified_requests_before_creating_a_stage() {
    let (reader, source_evidence) = adapter_peer(State::default());
    let (writer, destination_evidence) = adapter_peer(State::default());
    let (source, source_peer) = test_sftp::connect(reader).await;
    let (destination, destination_peer) = test_sftp::connect(writer).await;
    let expected = source_attrs(CONTENT.len() as u64);
    let missing_size = FileAttributes {
        size: None,
        ..expected.clone()
    };
    let (stop, stopped) = oneshot::channel();
    stop.send(()).unwrap();

    for (reader, attrs, cancellation, kind) in [
        (
            &source,
            &expected,
            Some(stopped),
            io::ErrorKind::Interrupted,
        ),
        (&destination, &expected, None, io::ErrorKind::InvalidInput),
        (&source, &missing_size, None, io::ErrorKind::InvalidInput),
    ] {
        let Err(failure) = destination
            .stage_sftp_relay(
                (reader, SOURCE, attrs),
                (FINAL, &private_sibling(FINAL).unwrap()),
                options(false),
                (cancellation, None),
            )
            .await
        else {
            panic!("unqualified relay created a stage");
        };
        assert!(matches!(&failure.error, SftpMutation::Failed(error) if error.kind() == kind));
        assert_eq!(failure.writer, SftpWriterState::Absent);
        assert_eq!(failure.acknowledged_bytes, 0);
    }
    assert_eq!(source_evidence.lock().unwrap().opens, 0);
    assert_eq!(destination_evidence.lock().unwrap().opens, 0);
    test_sftp::finish(source, source_peer).await;
    test_sftp::finish(destination, destination_peer).await;
}

#[tokio::test]
async fn cancelling_relay_during_source_init_releases_both_slots_without_a_writer() {
    let (gate, entered, release) = test_sftp::gate();
    let (reader, _) = adapter_peer(State {
        hold_init: Some(gate),
        ..Default::default()
    });
    let (writer, observed) = adapter_peer(State::default());
    // The SSH peer can acknowledge EOF while its SFTP handler is stalled.
    let (source, source_peer) =
        test_sftp::connect_controlled(reader, Default::default(), Default::default()).await;
    let (destination, destination_peer) = test_sftp::connect(writer).await;
    let expected = source_attrs(CONTENT.len() as u64);
    let stage = private_sibling(FINAL).unwrap();
    let (stop, stopped) = oneshot::channel();
    let (result, ()) = tokio::join!(
        timeout(
            DISCONNECT_TIMEOUT,
            destination.stage_sftp_relay(
                (&source, SOURCE, &expected),
                (FINAL, &stage),
                options(false),
                (Some(stopped), None),
            )
        ),
        async {
            timeout(DISCONNECT_TIMEOUT, entered).await.unwrap().unwrap();
            stop.send(()).unwrap();
        }
    );
    let Err(failure) = result.expect("cancellation must not wait for source INIT") else {
        panic!("cancelled relay created a stage");
    };
    assert!(
        matches!(failure.error, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::Interrupted)
    );
    assert_eq!(failure.writer, SftpWriterState::Absent);
    assert_eq!(failure.acknowledged_bytes, 0);
    assert_eq!(observed.lock().unwrap().opens, 0);
    for session in [&source, &destination] {
        drop(
            timeout(DISCONNECT_TIMEOUT, session.capacity.acquire(Work::Browse))
                .await
                .unwrap(),
        );
    }
    let _ = release.send(());
    test_sftp::finish(source, source_peer).await;
    test_sftp::finish(destination, destination_peer).await;
}

#[tokio::test]
async fn cancelling_either_relay_leg_stops_writes_and_drains_the_owned_stage() {
    for boundary in [Boundary::Read, Boundary::Write] {
        let (stop, stopped) = oneshot::channel();
        let mut read_state = State::default();
        let mut write_state = State::default();
        if boundary == Boundary::Read {
            read_state.cancel_after = Some((boundary, stop));
        } else {
            write_state.cancel_after = Some((boundary, stop));
        }
        let (reader, _) = adapter_peer(read_state);
        let (writer, evidence) = adapter_peer(write_state);
        let (source, source_peer) = test_sftp::connect(reader).await;
        let (destination, destination_peer) = test_sftp::connect(writer).await;
        let expected = source_attrs(CONTENT.len() as u64);

        let Err(failure) = destination
            .stage_sftp_relay(
                (&source, SOURCE, &expected),
                (FINAL, &private_sibling(FINAL).unwrap()),
                options(false),
                (Some(stopped), None),
            )
            .await
        else {
            panic!("cancelled relay returned a verified stage");
        };
        assert!(
            matches!(&failure.error, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::Interrupted)
        );
        assert_eq!(failure.writer, SftpWriterState::Closed);
        assert_eq!(
            failure.acknowledged_bytes,
            if boundary == Boundary::Read {
                0
            } else {
                CONTENT.len() as u64
            }
        );
        {
            let state = evidence.lock().unwrap();
            assert_stage_receipt(&failure, &state, true);
            assert_eq!(state.writes, usize::from(boundary == Boundary::Write));
            assert_eq!(state.closes, [SftpHandle::from(STAGE_HANDLE)]);
        }
        test_sftp::finish(source, source_peer).await;
        test_sftp::finish(destination, destination_peer).await;
    }
}
