use super::*;
use russh_sftp::protocol::Status;

fn denied() -> Error {
    Error::Status(Status {
        id: 1,
        status_code: StatusCode::PermissionDenied,
        error_message: String::new(),
        language_tag: String::new(),
    })
}

#[tokio::test]
async fn write_window_keeps_out_of_order_acks_when_an_earlier_reply_is_lost() {
    use SftpRequestIssue::{Rejected, Unresolved};

    let (transport, mut peer) = tokio::io::duplex(128);
    let sftp = RawSftpSession::new(transport);
    let (version, ()) = tokio::join!(sftp.init(), accept_init(&mut peer));
    assert_eq!(version.unwrap().version, 3);
    let stopping = AtomicBool::new(false);
    let mut pending = Pending {
        stopping: &stopping,
        stage_to_close: None,
        progress: WriterProgress::default(),
    };
    let handle = SftpHandle::from(b"file".as_slice());
    let write = pending.write_window(&sftp, &handle, [vec![1], vec![2], vec![3], vec![4]]);
    let replies = async {
        let ids = read_write_ids(&mut peer).await;
        send_status(&mut peer, ids[3], StatusCode::Ok).await;
        send_status(&mut peer, ids[2], StatusCode::PermissionDenied).await;
        send_status(&mut peer, ids[1], StatusCode::Ok).await;
    };
    // The channel owner bounds cancellation drain and then drops the writer future.
    let budget = std::time::Duration::from_millis(500);
    let (result, replies) = tokio::join!(timeout(budget, write), timeout(budget, replies));
    replies.unwrap();
    assert!(result.is_err());
    assert_eq!(pending.progress.bytes, 2);
    assert_eq!(
        pending.progress.receipt.unresolved(),
        Some(SftpRequest::Write)
    );
    let issues = [Some(Unresolved), None, Some(Rejected), None];
    for (offset, (range, issue)) in pending
        .progress
        .receipt
        .writes()
        .iter()
        .zip(issues)
        .enumerate()
    {
        assert_eq!(
            *range,
            SftpWriteRange {
                offset: offset as u64,
                length: 1,
                issue
            }
        );
    }
    assert_eq!(pending.progress.receipt.writes().len(), issues.len());
}

async fn accept_init(peer: &mut tokio::io::DuplexStream) {
    use tokio::io::AsyncWriteExt as _;

    let mut init = [0; 9];
    peer.read_exact(&mut init).await.unwrap();
    assert_eq!(init, [0, 0, 0, 5, 1, 0, 0, 0, 3]);
    peer.write_all(&[0, 0, 0, 5, 2, 0, 0, 0, 3]).await.unwrap();
}

async fn read_write_ids(peer: &mut tokio::io::DuplexStream) -> [u32; payload::WINDOW] {
    let mut ids = [0; payload::WINDOW];
    for (offset, id) in ids.iter_mut().enumerate() {
        let size = peer.read_u32().await.unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), 6);
        *id = peer.read_u32().await.unwrap();
        assert_eq!(peer.read_u32().await.unwrap(), 4);
        assert_eq!(peer.read_u32().await.unwrap(), u32::from_be_bytes(*b"file"));
        assert_eq!(peer.read_u64().await.unwrap(), offset as u64);
        assert_eq!(size, 26);
        assert_eq!(peer.read_u32().await.unwrap(), 1);
        assert_eq!(peer.read_u8().await.unwrap(), offset as u8 + 1);
    }
    ids
}

async fn send_status(peer: &mut tokio::io::DuplexStream, id: u32, status: StatusCode) {
    use tokio::io::AsyncWriteExt as _;

    peer.write_u32(17).await.unwrap();
    peer.write_u8(101).await.unwrap();
    peer.write_u32(id).await.unwrap();
    peer.write_u32(status as u32).await.unwrap();
    peer.write_u32(0).await.unwrap();
    peer.write_u32(0).await.unwrap();
}

#[tokio::test]
async fn receipt_keeps_write_rejection_and_unconfirmed_close() {
    use SftpRequest::{Close, Open, Write};
    use SftpRequestIssue::{NotSubmitted, Rejected, Unresolved};
    let stopping = AtomicBool::new(false);
    let mut pending = Pending {
        stopping: &stopping,
        stage_to_close: None,
        progress: WriterProgress::default(),
    };
    pending.request(Open, async { Ok(()) }).await.unwrap();
    pending
        .request::<()>(Write, async { Err(denied()) })
        .await
        .unwrap_err();
    stopping.store(true, Ordering::Relaxed);
    pending
        .request::<()>(Write, async { panic!("unsent write polled") })
        .await
        .unwrap_err();
    assert!(matches!(
        pending
            .request::<()>(Close, async { Err(Error::UnexpectedPacket) })
            .await,
        Err(SftpMutation::OutcomeUnknown {
            operation: Close,
            ..
        })
    ));
    assert_eq!(pending.progress.receipt.last_acknowledged, Some(Open));
    assert_eq!(
        pending.progress.receipt.issues,
        [
            (Write, Rejected),
            (Write, NotSubmitted),
            (Close, Unresolved)
        ]
    );
}

#[tokio::test]
async fn observation_failure_does_not_add_or_erase_mutation_uncertainty() {
    use SftpRequest::{StageFstat, Write};
    use SftpRequestIssue::{ObservationFailed, Unresolved};
    let mut pending = Pending {
        stopping: &AtomicBool::new(false),
        stage_to_close: None,
        progress: WriterProgress::default(),
    };
    let fstat = || async { Err::<(), _>(Error::Timeout) };
    assert!(matches!(
        pending.request(StageFstat, fstat()).await,
        Err(SftpMutation::Failed(_))
    ));
    pending
        .request::<()>(Write, async { Err(Error::Timeout) })
        .await
        .unwrap_err();
    assert!(matches!(
        pending.request(StageFstat, fstat()).await,
        Err(SftpMutation::OutcomeUnknown {
            operation: Write,
            ..
        })
    ));
    assert_eq!(
        pending.progress.receipt.issues,
        [
            (StageFstat, ObservationFailed),
            (Write, Unresolved),
            (StageFstat, ObservationFailed),
        ]
    );
}
