use super::*;

const ORIGINAL: &[u8] = b"original";
const SEPARATE: &[u8] = b"separate";

pub(crate) async fn native_claim_equivalence(
    session: Arc<Session>,
    staging: &[u8],
    insensitive: bool,
) {
    for (directory, aliased_directory, first, second) in cases() {
        let parent = [staging, b"/", directory].concat();
        let alternate = [staging, b"/", aliased_directory].concat();
        session
            .mkdir_sftp_operation(&parent, None, None)
            .await
            .unwrap();
        if parent != alternate && !insensitive {
            session
                .mkdir_sftp_operation(&alternate, None, None)
                .await
                .unwrap();
        }
        let original = [parent.as_slice(), b"/", first].concat();
        let contender = [alternate.as_slice(), b"/", second].concat();
        session.stage_sftp(&original, ORIGINAL, None).await.unwrap();
        if insensitive {
            assert_bytes(&session, &contender, ORIGINAL).await;
        } else {
            assert_eq!(
                session.lstat_sftp(&contender).await.unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            session
                .stage_sftp(&contender, SEPARATE, None)
                .await
                .unwrap();
        }
        let retained = plan_for(&session, &original).await;
        let incoming = plan_for(&session, &contender).await;
        drive_native_claims(session.clone(), retained, incoming, insensitive).await;
        assert_bytes(&session, &original, ORIGINAL).await;
        assert_bytes(
            &session,
            &contender,
            if insensitive { ORIGINAL } else { SEPARATE },
        )
        .await;
        println!(
            "Native SFTP claim control: {directory:?}/{first:?} vs {aliased_directory:?}/{second:?}, lookup equivalent={insensitive}"
        );
    }
}

async fn assert_bytes(session: &Session, path: &[u8], expected: &[u8]) {
    assert_eq!(
        session
            .read_sftp_range(path, 0, expected.len(), None)
            .await
            .unwrap(),
        expected
    );
}

type Names = (&'static [u8], &'static [u8], &'static [u8], &'static [u8]);

fn cases() -> impl Iterator<Item = Names> {
    let ascii: [Names; 2] = [
        (b"claim-leaf", b"claim-leaf", b"Report", b"report"),
        (b"claim-Archive", b"claim-archive", b"report", b"report"),
    ];
    let unicode: Names = (
        b"claim-unicode",
        b"claim-unicode",
        "caf\u{e9}".as_bytes(),
        "cafe\u{301}".as_bytes(),
    );
    ascii
        .into_iter()
        .chain(cfg!(target_os = "macos").then_some(unicode))
}

async fn plan_for(session: &Session, path: &[u8]) -> Plan {
    permission_plan(session, path, session.lstat_sftp(path).await.unwrap())
}

async fn drive_native_claims(
    session: Arc<Session>,
    retained: Plan,
    incoming: Plan,
    insensitive: bool,
) {
    tokio::task::spawn_blocking(move || {
        let pool = attached(session);
        let mut driver = Driver::new();
        assert!(driver.coordinator.acquire(99, &retained).unwrap());
        driver.coordinator.quarantine(99);
        let id = submit(&mut driver, incoming, &pool);
        if insensitive {
            wait_for_block(&mut driver, id);
            cancel_contenders(&mut driver, &[id]);
        } else {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !driver.active.contains_key(&id) {
                driver.pump();
                assert!(Instant::now() < deadline, "distinct claimant did not start");
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(driver.finish(id).entries[0].outcome, Outcome::Completed);
        }
    })
    .await
    .unwrap();
}
