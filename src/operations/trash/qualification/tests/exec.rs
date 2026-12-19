use super::*;

#[tokio::test]
async fn denied_exec_leaves_the_sftp_channel_available() {
    let (session, endpoint) = test_sftp::connect_with_exec(fixture(), ExecReply::Denied).await;
    let result = session.trash_environment(&AtomicBool::new(false)).await;
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Unsupported));
    assert_eq!(session.lstat_sftp(SOURCE).await.unwrap().size, Some(7));
    test_sftp::finish(session, endpoint).await;
}

#[tokio::test]
async fn exec_failure_status_does_not_approve_an_otherwise_valid_reply() {
    let ExecReply::Output { stdout, .. } = exec_reply() else {
        unreachable!("successful fixture reply")
    };
    let reply = ExecReply::Output {
        stdout,
        stderr: b"fixture failure\n".to_vec(),
        status: 1,
        count: None,
    };
    let (session, endpoint) = test_sftp::connect_with_exec(fixture(), reply).await;
    let result = session.trash_environment(&AtomicBool::new(false)).await;
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::Unsupported));
    test_sftp::finish(session, endpoint).await;
}
