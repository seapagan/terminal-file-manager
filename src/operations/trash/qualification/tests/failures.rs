use super::*;

#[tokio::test]
async fn trash_refuses_unavailable_or_failed_proc_evidence_without_mutating() {
    let cases = [
        (
            EvidenceFault::EmptyReadlink(b"/proc/self/ns/mnt"),
            io::ErrorKind::Unsupported,
        ),
        (
            EvidenceFault::ProcRead(Ok(Vec::new())),
            io::ErrorKind::Unsupported,
        ),
        (
            EvidenceFault::ProcRead(Ok(vec![0; 16 * 1024 + 1])),
            io::ErrorKind::Unsupported,
        ),
        (
            EvidenceFault::ProcRead(Err(StatusCode::PermissionDenied)),
            io::ErrorKind::Unsupported,
        ),
        (
            EvidenceFault::ProcRead(Err(StatusCode::Failure)),
            io::ErrorKind::Other,
        ),
    ];
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let source = remote(&session, SOURCE);
    for (fault, expected) in cases {
        peer.0.lock().unwrap().evidence_fault = Some(fault);
        let error = qualify_fixture(&session, &source, &environment())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), expected, "{error}");
        assert_eq!(session.lstat_sftp(SOURCE).await.unwrap().size, Some(7));
        assert!(peer.mutation_requests().is_empty());
    }
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn trash_distinguishes_refused_source_evidence_from_transport_failure() {
    let peer = fixture();
    let (session, endpoint) = test_sftp::connect(peer.clone()).await;
    let environment = environment();
    for (fault, path, expected) in [
        (
            EvidenceFault::SourceStatus(StatusCode::PermissionDenied),
            SOURCE,
            io::ErrorKind::Unsupported,
        ),
        (
            EvidenceFault::SourceStatus(StatusCode::Failure),
            SOURCE,
            io::ErrorKind::Other,
        ),
        (
            EvidenceFault::EmptyReadlink(VOLUME_LINK),
            VOLUME_LINK,
            io::ErrorKind::Unsupported,
        ),
    ] {
        peer.0.lock().unwrap().evidence_fault = Some(fault);
        let error = qualify_fixture(&session, &remote(&session, path), &environment)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), expected, "{error}");
        assert!(peer.mutation_requests().is_empty());
    }
    test_sftp::finish(session, endpoint).await;
}
