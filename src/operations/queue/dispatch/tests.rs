use super::*;
use std::path::PathBuf;

#[test]
fn destination_reservation_preserves_exact_request_and_waits_for_the_coordinator() {
    for (ack, allowed) in [(Some(true), true), (Some(false), false), (None, false)] {
        let (send, receive) = mpsc::sync_channel(1);
        let path = operations::OperationPath::Local(PathBuf::from("new sibling"));
        std::thread::scope(|scope| {
            let requested_path = path.clone();
            let worker = scope.spawn(move || reserve_destination(21, requested_path, &send));
            let Message::ReserveDestination {
                id,
                path: requested,
                accepted,
            } = receive.recv().unwrap()
            else {
                panic!("expected a destination reservation");
            };
            assert_eq!(id, 21);
            assert_eq!(requested, path);
            if let Some(ack) = ack {
                accepted.send(ack).unwrap();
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
        reserve_destination(9, path, &send),
        Decision::Cancel
    ));
}

mod signals;
