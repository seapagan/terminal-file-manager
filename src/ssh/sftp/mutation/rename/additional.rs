use super::*;

const SIBLING: &[u8] = b"/from/item-\xff.new";

#[tokio::test]
async fn sibling_rename_validates_shared_parent_once_per_phase() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, SIBLING, None).unwrap();
    let shared = || parent_stats().into_iter().take(2);
    let steps = shared().chain(shared()).chain([
        Step::Stat(SOURCE, Ok(expected.clone())),
        Step::Stat(SIBLING, Err(StatusCode::NoSuchFile)),
        Step::Rename {
            posix: false,
            status: StatusCode::Ok,
        },
    ]);
    run(rename, steps, false, true).await.unwrap();
}

#[tokio::test]
async fn initial_parent_capture_failure_blocks_either_operand() {
    let expected = attrs(0o100644);
    for (index, path) in [(1, b"/from".as_slice()), (3, b"/to".as_slice())] {
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
        let steps = parent_stats()
            .into_iter()
            .take(index)
            .chain([Step::Stat(path, Err(StatusCode::PermissionDenied))]);
        assert_failed(
            run(rename, steps, false, true).await,
            io::ErrorKind::PermissionDenied,
        );
    }
}

#[tokio::test]
async fn source_lstat_refusal_propagates_before_destination_check() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(parent_stats())
        .chain([Step::Stat(SOURCE, Err(StatusCode::PermissionDenied))]);
    assert_failed(
        run(rename, steps, false, true).await,
        io::ErrorKind::PermissionDenied,
    );
}

#[tokio::test]
async fn replacement_requires_an_accessible_approved_destination() {
    let expected = attrs(0o100644);
    let previous = attrs(0o120777);
    for (observed, kind) in [
        (
            Err(StatusCode::PermissionDenied),
            io::ErrorKind::PermissionDenied,
        ),
        (Err(StatusCode::NoSuchFile), io::ErrorKind::InvalidInput),
    ] {
        let rename = Rename::new(SOURCE, &expected, None, DESTINATION, Some(&previous)).unwrap();
        let steps = parent_stats().into_iter().chain(guard(&rename, observed));
        assert_failed(run(rename, steps, false, true).await, kind);
    }
}

#[tokio::test]
async fn cancellation_after_fresh_destination_lstat_prevents_mutation() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Err(StatusCode::NoSuchFile)))
        .chain([Step::Cancel]);
    assert_failed(
        run(rename, steps, false, true).await,
        io::ErrorKind::Interrupted,
    );
}

#[tokio::test]
async fn cancellation_after_unsupported_posix_reply_blocks_fallback_guards() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, Some(&expected)).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Ok(expected.clone())))
        .chain([
            Step::Rename {
                posix: true,
                status: StatusCode::OpUnsupported,
            },
            Step::Cancel,
        ]);
    assert_failed(
        run(rename, steps, false, true).await,
        io::ErrorKind::Interrupted,
    );
}

#[tokio::test]
async fn successful_rename_receipt_survives_cancellation_after_submission() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, None).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Err(StatusCode::NoSuchFile)))
        .chain([
            Step::Rename {
                posix: false,
                status: StatusCode::Ok,
            },
            Step::Cancel,
        ]);
    run(rename, steps, false, true).await.unwrap();
}

#[tokio::test]
async fn standard_replacement_refusal_skips_new_name_collision_probe() {
    let expected = attrs(0o100644);
    let rename = Rename::new(SOURCE, &expected, None, DESTINATION, Some(&expected)).unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Ok(expected.clone())))
        .chain([Step::Rename {
            posix: false,
            status: StatusCode::Failure,
        }]);
    assert_failed(run(rename, steps, false, false).await, io::ErrorKind::Other);
}

#[test]
fn source_evidence_rejects_empty_link_target_and_target_on_regular_file() {
    for (mode, target) in [(0o120777, b"".as_slice()), (0o100644, TARGET)] {
        assert_failed(
            Rename::new(SOURCE, &attrs(mode), Some(target), DESTINATION, None).map(|_| ()),
            io::ErrorKind::InvalidInput,
        );
    }
}

#[tokio::test]
async fn unsupported_posix_reply_rechecks_link_before_fallback_destination() {
    let expected = attrs(0o120777);
    let previous = attrs(0o100644);
    let rename = Rename::new(
        SOURCE,
        &expected,
        Some(TARGET),
        DESTINATION,
        Some(&previous),
    )
    .unwrap();
    let steps = parent_stats()
        .into_iter()
        .chain(guard(&rename, Ok(previous.clone())))
        .chain([Step::Rename {
            posix: true,
            status: StatusCode::OpUnsupported,
        }])
        .chain(parent_stats())
        .chain([
            Step::Stat(SOURCE, Ok(expected.clone())),
            Step::ReadLink(b"../changed-during-extension"),
        ]);
    assert_failed(
        run(rename, steps, false, true).await,
        io::ErrorKind::InvalidInput,
    );
}
