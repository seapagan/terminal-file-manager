use super::*;
use crate::{
    fs::{self, IgnoreContext},
    workers::Value,
};
use std::sync::atomic::AtomicBool;

pub(super) fn prepared() -> (tempfile::TempDir, App, Pool, Runtime) {
    let root = tempfile::tempdir().unwrap();
    let mut app = App::new(root.path().into());
    let mut runtime = Runtime {
        mode: Mode::Native,
        ..Runtime::default()
    };
    for pane in 0..2 {
        app.complete_listing(
            pane,
            1,
            Ok(fs::list(
                root.path(),
                &IgnoreContext::isolated(),
                &AtomicBool::new(false),
            )
            .unwrap()),
        );
        let slot = &mut runtime.slots[pane];
        slot.worker = None;
        slot.path = Some(app.panes[pane].local_path().clone());
        slot.context = app.panes[pane].context;
        slot.sweep = Duration::from_secs(30);
    }
    (
        root,
        app,
        Pool::new(IgnoreContext::isolated()).unwrap(),
        runtime,
    )
}

pub(super) fn finish(app: &mut App, pool: &mut Pool) {
    while pool.active_count() != 0 {
        let completion = pool
            .next(Duration::from_secs(5))
            .expect("listing completion");
        let Value::Listing(result) = completion.value else {
            panic!("listing lane")
        };
        app.complete_listing(
            completion.request.pane,
            completion.request.generation,
            result,
        );
    }
}

#[test]
fn healthy_silent_watcher_reconciles_unconditionally_at_thirty_seconds() {
    let (root, mut app, mut pool, mut runtime) = prepared();
    std::fs::write(root.path().join("silent-change"), "data").unwrap();
    runtime.poll(&mut app, &mut pool, Duration::from_millis(29999));
    assert_eq!(pool.active_count(), 0);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(30));
    assert_eq!(pool.active_count(), 2);
    finish(&mut app, &mut pool);
    assert!(app.panes.iter().all(|p| {
        p.visible
            .iter()
            .any(|&index| p.entries[index].name == "silent-change")
    }));
    runtime.poll(&mut app, &mut pool, Duration::from_secs(31));
    assert_eq!(pool.active_count(), 0);
}

#[test]
fn native_watcher_skips_remote_pane_hints_and_reconciles_the_local_pane() {
    let (root, mut app, mut pool, mut runtime) = prepared();
    app.install_sftp(
        1,
        "/remote".into(),
        std::iter::empty(),
        crate::ssh::endpoint::Endpoint::parse("user@host").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                .parse()
                .unwrap(),
            authentication: crate::ssh::Authentication::Password,
        },
    );
    let generation = app.panes[1].generation;
    let stale_watch = runtime.slots[1].signals.clone();
    stale_watch.publish(ERROR | DIRTY);
    std::fs::write(root.path().join("local-change"), "data").unwrap();
    assert!(!runtime.poll(&mut app, &mut pool, Duration::from_secs(30)));
    assert_eq!(pool.active_count(), 1);
    finish(&mut app, &mut pool);
    assert_eq!(app.panes[0].entries[0].name, "local-change");
    assert_eq!(app.panes[1].generation, generation);
    assert!(app.panes[1].entries.is_empty());
    assert!(app.notifications.history.is_empty());
    assert_eq!(stale_watch.bits.load(Ordering::Acquire), ERROR | DIRTY);
}

#[test]
fn dirty_during_scan_never_cancels_it_and_requires_a_final_follow_up() {
    let (_root, mut app, mut pool, mut runtime) = prepared();
    pool.submit(app.request_refresh(0).unwrap());
    let generation = app.panes[0].generation;
    for time in 0..5000 {
        runtime.slots[0]
            .signals
            .bits
            .fetch_or(DIRTY, Ordering::Release);
        runtime.poll(&mut app, &mut pool, Duration::from_millis(time));
    }
    assert_eq!(app.panes[0].generation, generation);
    assert_eq!(pool.pending_count(), 0);
    finish(&mut app, &mut pool);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(5));
    assert_eq!(app.panes[0].generation, generation + 1);
    finish(&mut app, &mut pool);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(6));
    assert_eq!(pool.active_count(), 0);
}

#[test]
fn sustained_hints_throttle_scan_starts_and_require_a_final_catch_up() {
    let (_root, mut app, mut pool, mut runtime) = prepared();
    let mut starts = Vec::new();
    for millis in (0..=6500).step_by(10) {
        runtime.slots[0].signals.publish(DIRTY);
        let generation = app.panes[0].generation;
        runtime.poll(&mut app, &mut pool, Duration::from_millis(millis));
        if app.panes[0].generation != generation {
            starts.push(millis);
        }
        assert!(pool.pending_count() == 0 && pool.active_count() <= 1);
        finish(&mut app, &mut pool);
    }
    assert_eq!(starts.len(), 6);
    assert_eq!(starts[0], 1000);
    // The first post-scan hint arrives on the next ten-millisecond clock tick.
    assert!(
        starts
            .windows(2)
            .all(|pair| (1000..=1010).contains(&(pair[1] - pair[0])))
    );
    let generation = app.panes[0].generation;
    let final_start = starts.last().unwrap() + 1000;
    runtime.poll(&mut app, &mut pool, Duration::from_millis(final_start - 1));
    assert_eq!(app.panes[0].generation, generation);
    runtime.poll(&mut app, &mut pool, Duration::from_millis(final_start));
    assert_eq!(app.panes[0].generation, generation + 1);
    finish(&mut app, &mut pool);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(8));
    assert_eq!(pool.active_count(), 0);
}

#[test]
fn repeated_errors_are_bounded_and_fallback_recovers_without_warning_spam() {
    let (root, mut app, mut pool, mut runtime) = prepared();
    for time in (0..=2000).step_by(10) {
        runtime.slots[0]
            .signals
            .bits
            .store(ERROR | DIRTY, Ordering::Release);
        runtime.poll(&mut app, &mut pool, Duration::from_millis(time));
        finish(&mut app, &mut pool);
    }
    assert!(app.panes[0].generation <= 4);
    assert_eq!(app.notifications.history.len(), 1);
    assert!(runtime.slots[0].failed);
    std::fs::write(root.path().join("fallback"), "data").unwrap();
    runtime.poll(&mut app, &mut pool, Duration::from_secs(6));
    finish(&mut app, &mut pool);
    let pane = &app.panes[0];
    assert!(
        pane.visible
            .iter()
            .any(|&index| pane.entries[index].name == "fallback")
    );
    runtime.slots[0]
        .signals
        .bits
        .store(READY, Ordering::Release);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(7));
    assert!(!runtime.slots[0].failed);
    assert_eq!(app.notifications.history.len(), 2);
}

#[test]
fn old_subscription_cannot_dirty_a_new_context_or_override_pending_navigation() {
    let (_root, mut app, mut pool, mut runtime) = prepared();
    let next = tempfile::tempdir().unwrap();
    let old = runtime.slots[0].signals.clone();
    let navigation = app.request_listing(0, next.path().into());
    old.bits.store(DIRTY, Ordering::Release);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(30));
    assert_eq!(app.panes[0].generation, navigation.generation);
    assert_eq!(app.panes[0].pending.as_deref(), Some(next.path()));
    app.complete_listing(
        0,
        navigation.generation,
        Ok(fs::list(
            next.path(),
            &IgnoreContext::isolated(),
            &AtomicBool::new(false),
        )
        .unwrap()),
    );
    runtime.poll(&mut app, &mut pool, Duration::from_secs(31));
    finish(&mut app, &mut pool);
    old.bits.store(DIRTY | ERROR, Ordering::Release);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(32));
    assert_eq!(pool.active_count(), 0);
    assert_eq!(*app.panes[0].local_path(), next.path());
}

#[test]
fn initial_listing_error_still_receives_bounded_automatic_reconciliation() {
    let root = tempfile::tempdir().unwrap();
    let mut app = App::new(root.path().into());
    app.complete_listing(0, 1, Err("transient initial error".into()));
    let mut runtime = Runtime {
        mode: Mode::Native,
        ..Runtime::default()
    };
    runtime.slots[0].worker = None;
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    runtime.poll(&mut app, &mut pool, Duration::from_secs(30));
    assert_eq!(pool.active_count(), 0);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(31));
    assert_eq!(pool.active_count(), 1);
    finish(&mut app, &mut pool);
    assert!(app.panes[0].error.is_none());
    assert!(app.panes[0].directory.is_some());
}

#[test]
fn recovery_before_the_next_ui_poll_does_not_leave_fallback_stuck() {
    let (_root, mut app, mut pool, mut runtime) = prepared();
    runtime.slots[0].failed = true;
    runtime.slots[0].signals.publish(ERROR | DIRTY);
    runtime.slots[0].signals.publish(READY | DIRTY);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(1));
    assert!(!runtime.slots[0].failed);
    assert_eq!(app.notifications.history.len(), 1);
    assert!(app.notifications.history[0].text.contains("recovered"));
}

#[test]
fn targeted_refreshes_do_not_postpone_the_periodic_full_sweep() {
    let (root, mut app, mut pool, mut runtime) = prepared();
    let path = root.path().join("known");
    std::fs::write(&path, "owned").unwrap();
    pool.submit(app.request_refresh(0).unwrap());
    finish(&mut app, &mut pool);
    let before = pool.listing_metrics();
    runtime.slots[0].signals.children([path]);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(1));
    runtime.poll(&mut app, &mut pool, Duration::from_millis(1200));
    finish(&mut app, &mut pool);
    assert_eq!(
        pool.listing_metrics().metadata_refreshes - before.metadata_refreshes,
        1
    );
    assert_eq!(pool.listing_metrics().full_scans, before.full_scans);
    runtime.poll(&mut app, &mut pool, Duration::from_secs(30));
    finish(&mut app, &mut pool);
    assert_eq!(pool.listing_metrics().full_scans - before.full_scans, 2);
}
