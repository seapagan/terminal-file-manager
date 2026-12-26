use super::*;
use std::io::ErrorKind;

#[tokio::test]
async fn negotiated_nofollow_updates_and_rechecks_exact_link_bytes() {
    let mut fixture = Peer::new(0o120777);
    fixture.extension = Some("1");
    run(&fixture, Some(RAW_LINK)).await.unwrap();
    assert_requests(&fixture, &["readlink", "nofollow", "readlink"]);
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o120750));
}

#[tokio::test]
async fn nofollow_never_falls_back_for_unqualified_or_rejected_symlinks() {
    for (revision, reject, expected) in [
        ("2", None, ErrorKind::Unsupported),
        ("1", Some(StatusCode::OpUnsupported), ErrorKind::Unsupported),
        (
            "1",
            Some(StatusCode::PermissionDenied),
            ErrorKind::PermissionDenied,
        ),
    ] {
        let mut fixture = Peer::new(0o120777);
        fixture.extension = Some(revision);
        fixture.reject = reject.map(|status| ("nofollow", status));
        let result = run(&fixture, Some(RAW_LINK)).await;
        if expected == ErrorKind::Unsupported {
            assert!(
                matches!(&result, Err(SftpMutation::Failed(error)) if
                    error.to_string().contains("server lacks no-follow permission updates for symbolic links")
                ),
                "{result:?}"
            );
        }
        assert_failed(result, expected);
        assert_requests(
            &fixture,
            if reject.is_some() {
                &["readlink", "nofollow"]
            } else {
                &[]
            },
        );
        assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o120777));
    }
}

#[tokio::test]
async fn regular_handle_falls_back_only_after_definite_unsupported_response() {
    for (status, requests) in [
        (
            StatusCode::OpUnsupported,
            &["open", "handle", "close", "nofollow"][..],
        ),
        (
            StatusCode::PermissionDenied,
            &["open", "handle", "close"][..],
        ),
        (StatusCode::ConnectionLost, &["open", "handle", "close"][..]),
    ] {
        let mut fixture = Peer::new(0o100600);
        fixture.extension = Some("1");
        fixture.reject = Some(("handle", status));
        let result = run(&fixture, None).await;
        match status {
            StatusCode::OpUnsupported => result.unwrap(),
            StatusCode::PermissionDenied => assert_failed(result, ErrorKind::PermissionDenied),
            StatusCode::ConnectionLost => assert_unknown(result, SftpRequest::Fsetstat),
            _ => unreachable!(),
        }
        assert_requests(&fixture, requests);
    }
}

#[tokio::test]
async fn advertised_nofollow_follows_handle_preference_for_files_and_directories() {
    for (mode, deny_read, requests) in [
        (0o100600, false, &["open", "handle", "close"][..]),
        (0o100000, true, &["open", "nofollow"][..]),
        (0o040000, false, &["nofollow"][..]),
    ] {
        let mut fixture = Peer::new(mode);
        fixture.extension = Some("1");
        fixture.open_error = deny_read.then_some(StatusCode::PermissionDenied);
        run(&fixture, None).await.unwrap();
        assert_requests(&fixture, requests);
        assert_eq!(
            fixture.actual.lock().unwrap().permissions,
            Some(mode & !0o7777 | 0o750)
        );
    }
}

#[tokio::test]
async fn failed_handle_observation_falls_back_only_when_definitively_unsupported() {
    let mut fixture = Peer::new(0o100600);
    fixture.open_error = Some(StatusCode::NoSuchFile);
    assert_failed(run(&fixture, None).await, ErrorKind::NotFound);
    assert_requests(&fixture, &["open"]);

    let mut fixture = Peer::new(0o100600);
    fixture.reject = Some(("fstat", StatusCode::OpUnsupported));
    fixture.extension = Some("1");
    run(&fixture, None).await.unwrap();
    assert_requests(&fixture, &["open", "close", "nofollow"]);

    let mut fixture = Peer::new(0o100600);
    fixture.reject = Some(("fstat", StatusCode::PermissionDenied));
    assert_failed(run(&fixture, None).await, ErrorKind::PermissionDenied);
    assert_requests(&fixture, &["open", "close"]);
}

#[tokio::test]
async fn unexpected_nofollow_reply_is_unknown_even_when_the_mode_changed() {
    let mut fixture = Peer::new(0o040700);
    fixture.extension = Some("1");
    fixture.observation = Observation::UnexpectedReply;
    assert_unknown(run(&fixture, None).await, SftpRequest::Lsetstat);
    assert_requests(&fixture, &["nofollow"]);
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o040750));
}

#[tokio::test]
async fn invalid_permission_operands_are_rejected_before_remote_io() {
    let fixture = Peer::new(0o100600);
    let (session, server) = test_sftp::connect(fixture.clone()).await;
    let target = SftpString::from(RAW_LINK);
    for (path, permissions, evidence, mode) in [
        (b"/".as_slice(), Some(0o100600), None, 0o600),
        (TARGET, None, None, 0o600),
        (TARGET, Some(0o100600), None, 0o10000),
        (TARGET, Some(0o010600), None, 0o600),
        (TARGET, Some(0o120777), None, 0o600),
        (TARGET, Some(0o100600), Some(&target), 0o600),
    ] {
        let attrs = FileAttributes {
            permissions,
            ..Default::default()
        };
        let result = session
            .chmod_sftp_operation(path, &attrs, evidence, mode, None)
            .await;
        assert_failed(result, ErrorKind::InvalidInput);
    }
    assert_requests(&fixture, &[]);
    test_sftp::finish(session, server).await;
}

#[tokio::test]
async fn path_fallback_requires_definite_nofollow_unsupported_and_fresh_ancestry() {
    let mut fixture = Peer::new(0o040700);
    fixture.extension = Some("1");
    fixture.reject = Some(("nofollow", StatusCode::OpUnsupported));
    run(&fixture, None).await.unwrap();
    assert_requests(&fixture, &["nofollow", "path"]);

    for (status, observation) in [
        (StatusCode::OpUnsupported, Observation::ChangedParent),
        (StatusCode::PermissionDenied, Observation::Stable),
        (StatusCode::ConnectionLost, Observation::Stable),
    ] {
        let mut fixture = Peer::new(0o040700);
        fixture.extension = Some("1");
        fixture.reject = Some(("nofollow", status));
        fixture.observation = observation;
        let result = run(&fixture, None).await;
        match status {
            StatusCode::OpUnsupported => assert_failed(result, ErrorKind::InvalidInput),
            StatusCode::PermissionDenied => assert_failed(result, ErrorKind::PermissionDenied),
            StatusCode::ConnectionLost => assert_unknown(result, SftpRequest::Lsetstat),
            _ => unreachable!(),
        }
        assert_requests(&fixture, &["nofollow"]);
    }
}

#[tokio::test]
async fn unsupported_handle_rechecks_ancestry_before_path_fallback() {
    let mut fixture = Peer::new(0o100600);
    fixture.reject = Some(("handle", StatusCode::OpUnsupported));
    fixture.observation = Observation::ChangedParent;
    assert_failed(run(&fixture, None).await, ErrorKind::InvalidInput);
    assert_requests(&fixture, &["open", "handle", "close"]);
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o100600));
}

#[tokio::test]
async fn fresh_handle_and_link_checks_stop_before_mutation() {
    let mut regular = Peer::new(0o100600);
    regular.observation = Observation::ChangedHandle;
    assert_failed(run(&regular, None).await, ErrorKind::InvalidInput);
    assert_requests(&regular, &["open", "close"]);

    let mut link = Peer::new(0o120777);
    link.extension = Some("1");
    link.observation = Observation::ChangedLink;
    assert_failed(run(&link, Some(RAW_LINK)).await, ErrorKind::InvalidInput);
    assert_requests(&link, &["readlink"]);
}

#[tokio::test]
async fn acknowledged_change_requires_matching_mode_identity_parents_and_link_target() {
    for observation in [
        Observation::StaleMode,
        Observation::ChangedOwner,
        Observation::ChangedParent,
    ] {
        let mut fixture = Peer::new(0o040700);
        fixture.observation = observation;
        assert_unknown(run(&fixture, None).await, VERIFY);
        assert_requests(&fixture, &["path"]);
    }

    let mut link = Peer::new(0o120777);
    link.extension = Some("1");
    link.observation = Observation::RetargetedLink;
    assert_unknown(run(&link, Some(RAW_LINK)).await, VERIFY);
    assert_requests(&link, &["readlink", "nofollow", "readlink"]);
}

#[tokio::test]
async fn cancellation_before_submission_sends_no_permission_request() {
    let fixture = Peer::new(0o100600);
    let expected = fixture.actual.lock().unwrap().clone();
    let (session, server) = test_sftp::connect(fixture.clone()).await;
    let (cancel, cancelled) = oneshot::channel();
    cancel.send(()).unwrap();
    let result = session
        .chmod_sftp_operation(TARGET, &expected, None, 0o750, Some(cancelled))
        .await;
    assert_failed(result, ErrorKind::Interrupted);
    assert_requests(&fixture, &[]);
    test_sftp::finish(session, server).await;
}

#[tokio::test]
async fn cancellation_during_acknowledged_readback_retains_the_unknown_phase() {
    let mut fixture = Peer::new(0o100600);
    fixture.observation = Observation::WithheldReadback;
    let expected = fixture.actual.lock().unwrap().clone();
    let (session, server) = test_sftp::connect(fixture.clone()).await;
    let (cancel, cancelled) = oneshot::channel();
    let (result, ()) = timeout(CONNECT_TIMEOUT, async {
        tokio::join!(
            session.chmod_sftp_operation(TARGET, &expected, None, 0o750, Some(cancelled)),
            async {
                fixture.reached.notified().await;
                cancel.send(()).unwrap();
            },
        )
    })
    .await
    .unwrap();
    assert_unknown(result, VERIFY);
    assert_requests(&fixture, &["open", "handle", "close"]);
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o100750));
    test_sftp::finish(session, server).await;
}

#[tokio::test]
async fn lost_nofollow_reply_reports_unknown_and_never_retries() {
    let mut fixture = Peer::new(0o120777);
    fixture.extension = Some("1");
    fixture.observation = Observation::WithheldReply;
    let expected = fixture.actual.lock().unwrap().clone();
    let (session, server) = test_sftp::connect(fixture.clone()).await;
    let disconnect = server.handle();
    let target = SftpString::from(RAW_LINK);
    let (result, ()) = timeout(CONNECT_TIMEOUT, async {
        tokio::join!(
            session.chmod_sftp_operation(TARGET, &expected, Some(&target), 0o750, None),
            async {
                fixture.reached.notified().await;
                disconnect
                    .disconnect(
                        russh::Disconnect::ByApplication,
                        "fixture withheld chmod reply".into(),
                        String::new(),
                    )
                    .await
                    .unwrap();
            },
        )
    })
    .await
    .unwrap();
    assert_unknown(result, SftpRequest::Lsetstat);
    assert_requests(&fixture, &["readlink", "nofollow"]);
    assert_eq!(fixture.actual.lock().unwrap().permissions, Some(0o120750));
    test_sftp::finish(session, server).await;
}

async fn run(fixture: &Peer, target: Option<&[u8]>) -> Result<(), SftpMutation> {
    let expected = fixture.actual.lock().unwrap().clone();
    let target = target.map(SftpString::from);
    let (session, server) = test_sftp::connect(fixture.clone()).await;
    let result = session
        .chmod_sftp_operation(TARGET, &expected, target.as_ref(), 0o750, None)
        .await;
    test_sftp::finish(session, server).await;
    result
}

fn assert_requests(fixture: &Peer, expected: &[&str]) {
    assert_eq!(*fixture.requests.lock().unwrap(), expected);
}

fn assert_failed(result: Result<(), SftpMutation>, expected: ErrorKind) {
    assert!(
        matches!(&result, Err(SftpMutation::Failed(error)) if error.kind() == expected),
        "{result:?}"
    );
}

fn assert_unknown(result: Result<(), SftpMutation>, phase: SftpRequest) {
    assert!(
        matches!(&result, Err(SftpMutation::OutcomeUnknown { operation, .. }) if *operation == phase),
        "{result:?}"
    );
}
