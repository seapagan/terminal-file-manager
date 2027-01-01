use super::*;
use std::path::PathBuf;

#[test]
fn destination_reservation_preserves_exact_request_and_waits_for_the_coordinator() {
    for (ack, allowed) in [(Some(true), true), (Some(false), false), (None, false)] {
        let (send, receive) = mpsc::sync_channel(1);
        let path = operations::OperationPath::Local(PathBuf::from("new sibling"));
        std::thread::scope(|scope| {
            let requested_path = path.clone();
            let worker = scope.spawn(move || {
                reserve_destination(21, requested_path, 1, &send, |_| unreachable!())
            });
            let Message::ReserveDestination {
                id,
                path: requested,
                accepted,
                siblings,
                ..
            } = receive.recv().unwrap()
            else {
                panic!("expected a destination reservation");
            };
            assert_eq!(id, 21);
            assert_eq!(requested, path);
            assert!(siblings.is_empty());
            if let Some(ack) = ack {
                accepted
                    .send(Ok(if ack {
                        Admission::Granted
                    } else {
                        Admission::Waiting
                    }))
                    .unwrap();
            } else {
                drop(accepted);
            }
            let decision = worker.join().unwrap();
            assert!(matches!(
                (decision, allowed),
                (Decision::Replace, true) | (Decision::Cancel, false)
            ));
        });
    }
}

#[test]
fn failed_coordinator_delivery_never_approves_a_destination() {
    let (send, receive) = mpsc::sync_channel(1);
    drop(receive);
    let path = operations::OperationPath::Local(PathBuf::from("unused"));
    assert!(matches!(
        reserve_destination(9, path, 1, &send, |_| unreachable!()),
        Decision::Cancel
    ));
}

mod signals;
