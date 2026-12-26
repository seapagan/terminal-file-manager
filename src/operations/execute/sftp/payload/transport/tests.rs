use super::*;
use crate::{
    operations::execute::sftp::transport::tests::{DirectoryPeer, MOVED, TARGET, remote_path},
    ssh::test_sftp,
};

mod copy;
mod moves;

#[tokio::test]
async fn session_payload_adapter_retains_then_discards_a_rejected_link_stage() {
    let (session, peer) = test_sftp::connect(DirectoryPeer::default()).await;
    let cancel = AtomicBool::new(false);
    let destination = remote_path(&session, MOVED);
    let mut transport = SessionTransport::single(&session);
    let stage = transport.stage_path(&destination).unwrap();
    let owned = transport
        .stage_link(&destination, &stage, TARGET, &cancel)
        .await
        .unwrap();
    assert!(UploadStage::approves(&owned, None));
    let wrong = remote_path(&session, b"/elsewhere/link");
    let Err(rejection) = UploadStage::publish(owned, &wrong, SftpCommit::Publish, &cancel).await
    else {
        panic!("link stage was published to an unapproved destination");
    };
    let (error, _, owned) = *rejection;
    assert!(
        matches!(error, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::InvalidInput)
    );
    let owned = owned.expect("known rejection must return ownership");
    assert_eq!(owned.path(), stage);
    UploadStage::discard(owned).await.unwrap();
    let error = session.lstat_sftp(&stage).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);

    let stage = transport.stage_path(&destination).unwrap();
    let owned = transport
        .stage_link(&destination, &stage, TARGET, &cancel)
        .await
        .unwrap();
    let publication = UploadStage::publish(owned, &destination, SftpCommit::Publish, &cancel).await;
    assert!(matches!(publication, Ok(None)));
    assert_eq!(
        Transport::stat(&mut transport, &destination, None)
            .await
            .unwrap()
            .file_type(),
        FileType::Symlink
    );
    assert_eq!(
        Transport::read_link(&mut transport, &destination, None)
            .await
            .unwrap()
            .as_bytes(),
        TARGET
    );
    test_sftp::finish(session, peer).await;
}
