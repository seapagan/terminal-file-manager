//! Runtime orchestration: terminal events and bounded worker results meet here.
mod clipboard;
mod operations;
mod refresh;
mod requests;
mod sftp_preview;
mod ssh;
mod ssh_storage;
use crate::{
    app::{App, Request, RequestKind},
    color::Theme,
    fs::IgnoreContext,
    input::{Bindings, Controller},
    settings::{Configuration, Settings},
    terminal::{self, NativeTerminal},
    ui,
    workers::{Pool, Value},
};
use refresh::{Renderer, collect, tick};
pub use sftp_preview::run_sftp_preview;
use std::{
    io::{self, IsTerminal},
    path::Path,
    time::{Duration, Instant},
};

/// Browse an explicit native directory; failures never substitute another target.
///
/// # Errors
/// Reports path/configuration/nonterminal/setup/application/persistence errors.
pub fn run(path: &Path) -> Result<(), String> {
    run_startup(&crate::startup::Startup {
        paths: vec![path.into()],
        ..Default::default()
    })
}

/// Browse zero, one or two explicit native locations with optional dual layout.
///
/// # Errors
/// Reports either selected path's error before terminal setup; never substitutes a path.
pub fn run_startup(options: &crate::startup::Startup) -> Result<(), String> {
    let mut config = Configuration::open()?;
    let settings = config.preferences();
    let app = options.prepare(&settings)?;
    if options.save_session {
        return crate::startup::session_store()?.save(&app);
    }
    require_terminal()?;
    browse(app, settings, &mut config, None)
}

fn require_terminal() -> Result<(), String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("interactive browsing requires a terminal on stdin and stdout".into());
    }
    Ok(())
}

fn browse(
    app: App,
    settings: Settings,
    config: &mut Configuration,
    sftp: Option<crate::ssh::Session>,
) -> Result<(), String> {
    let bindings = Bindings::new(&settings.bindings)?;
    let mut controller = Controller::new(app, bindings, settings.clone());
    controller.check_compound_extensions(env!("CARGO_PKG_VERSION"))?;
    config.synchronize(&mut controller);
    let mut theme = Theme::for_stdout();
    theme.apply_settings(&settings).map_err(|e| e.to_string())?;
    let mut pool = Pool::new(IgnoreContext::default()).map_err(|e| e.to_string())?;
    let mut jobs = crate::operations::Queue::with_concurrency(settings.operation_concurrency)
        .map_err(|error| error.to_string())?;
    requests::initialize(&mut controller, &mut pool, config, sftp);
    let result = run_terminal(&mut controller, &mut pool, &mut jobs, &theme, config);
    drop(jobs);
    let persisted = pool.finish_ssh_storage().map_err(|error| error.to_string());
    let closed = pool.shutdown_ssh().map_err(|error| error.to_string());
    result.and(persisted).and(closed)?;
    save_state(controller)
}

fn run_terminal(
    controller: &mut Controller,
    pool: &mut Pool,
    jobs: &mut crate::operations::Queue,
    theme: &Theme,
    config: &mut Configuration,
) -> Result<(), String> {
    #[cfg(windows)]
    let mut owners =
        crate::owner::windows::runtime::Runtime::new().map_err(|error| error.to_string())?;
    terminal::with_terminal(controller.preferences.mouse, |terminal| {
        #[cfg(windows)]
        {
            drive(terminal, controller, pool, jobs, theme, config, &mut owners)
        }
        #[cfg(not(windows))]
        {
            drive(terminal, controller, pool, jobs, theme, config)
        }
    })
    .map_err(|e| e.to_string())
}

fn save_state(controller: Controller) -> Result<(), String> {
    if controller.save_session {
        if let Some(snapshot) = &controller.app.operations.exit_snapshot {
            crate::startup::session_store()?.save_snapshot(snapshot)?;
        } else {
            crate::startup::session_store()?.save(&controller.app)?;
        }
    }
    Ok(())
}

fn drive(
    terminal: &mut NativeTerminal,
    controller: &mut Controller,
    pool: &mut Pool,
    jobs: &mut crate::operations::Queue,
    theme: &Theme,
    config: &mut Configuration,
    #[cfg(windows)] owners: &mut crate::owner::windows::runtime::Runtime,
) -> io::Result<()> {
    let started = Instant::now();
    let mut metadata: [Option<(Request, Instant)>; 2] = [None, None];
    let mut dirty = true;
    let mut watches = crate::watch::Runtime::default();
    let mut clipboard = crate::clipboard::runtime::Runtime::default();
    let mut renderer = Renderer::new(ui::geometry(&controller.app, terminal.size()?.into()));
    while !controller.quit {
        dirty |= controller.app.notifications.advance(started.elapsed());
        dirty |= tick(&mut controller.app, renderer.geometry.footer.width);
        dirty |= ui::animate_preview(&mut controller.app, started.elapsed());
        dirty |= collect_io(controller, pool)?;
        dirty |= operations::collect(controller, jobs, pool);
        dirty |= watches.poll(&mut controller.app, pool, started.elapsed());
        dirty |= controller.reconcile_footer();
        dirty |= clipboard::collect(controller, &mut clipboard);
        requests::deferred_listings(&mut controller.app, pool);
        dirty |= schedule_metadata(controller, pool, &mut metadata);
        #[cfg(windows)]
        {
            dirty |= owners.poll(&mut controller.app, &renderer.geometry);
        }
        if dirty {
            renderer.draw(terminal, &mut controller.app, theme)?;
            dirty = false;
        }
        if crossterm::event::poll(Duration::from_millis(16))? {
            requests::dispatch_event(
                controller,
                &renderer.geometry,
                started,
                pool,
                jobs,
                config,
                &mut clipboard,
            )?;
            dirty = true;
        }
    }
    pool.cancel_sftp_validations();
    clipboard::shutdown(controller, &mut clipboard)
}

fn collect_io(controller: &mut Controller, pool: &mut Pool) -> io::Result<bool> {
    Ok(collect(controller, pool, ssh::input_pending(controller)?)
        | ssh_storage::collect(controller, pool))
}

fn schedule_metadata(
    controller: &mut Controller,
    pool: &mut Pool,
    pending: &mut [Option<(Request, Instant)>; 2],
) -> bool {
    let mut changed = false;
    for (pane, slot) in pending.iter_mut().enumerate() {
        let generation = controller.app.details[pane].generation;
        if let Some(request) = controller.app.request_metadata(pane) {
            pool.cancel(pane, request.kind.clone());
            pool.cancel(pane, RequestKind::Totals);
            *slot = Some((request, Instant::now()));
        }
        changed |= generation != controller.app.details[pane].generation;
        if !controller.app.details[pane].counting {
            pool.cancel(pane, RequestKind::Totals);
        }
        let visible =
            (controller.app.sidebar || controller.app.popup) && pane == controller.app.active;
        if visible
            && slot
                .as_ref()
                .is_some_and(|(_, time)| time.elapsed() >= Duration::from_millis(80))
            && let Some((request, _)) = slot.take()
            && controller.app.metadata_request_current(&request)
        {
            pool.submit(request);
        }
    }
    changed
}

#[cfg(test)]
mod polling_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fs, input::Action};
    use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};

    pub(super) fn counting_controller(root: &Path) -> Controller {
        let directory = root.join("directory");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("file"), "1234").unwrap();
        let mut app = App::new(root.to_path_buf());
        app.complete_listing(
            0,
            1,
            Ok(fs::list(root, &IgnoreContext::isolated(), &AtomicBool::new(false)).unwrap()),
        );
        app.panes[0].move_cursor(1, 20);
        Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Settings::default(),
        )
    }

    pub(super) fn collect_until_idle(controller: &mut Controller, pool: &mut Pool) {
        assert!(drain_until_idle(controller, pool));
    }

    pub(super) fn drain_until_idle(controller: &mut Controller, pool: &mut Pool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut changed = false;
        while pool.active_count() != 0 {
            assert!(Instant::now() < deadline, "worker completion timed out");
            changed |= collect(controller, pool, false);
            std::thread::yield_now();
        }
        assert!(!collect(controller, pool, false));
        changed
    }

    #[test]
    fn worker_panics_are_visible_in_the_requesting_model() {
        for kind in [
            RequestKind::Listing,
            RequestKind::ParentListing(None),
            RequestKind::Metadata,
            RequestKind::Totals,
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut controller = counting_controller(root.path());
            let metadata = controller.app.request_metadata(0).unwrap();
            let request = match kind {
                RequestKind::Listing => controller.app.request_listing(0, root.path().into()),
                RequestKind::ParentListing(_) => controller.app.parent().unwrap(),

                RequestKind::Metadata => metadata,
                RequestKind::Totals => controller.app.request_totals().unwrap(),
                _ => unreachable!("native requests only"),
            };
            let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
            pool.before_execute = Some(Arc::new(|_, _| panic!("visible panic")));
            pool.submit(request.clone());
            collect_until_idle(&mut controller, &mut pool);
            let error = match kind {
                RequestKind::Listing | RequestKind::ParentListing(_) => {
                    controller.app.panes[0].error.as_ref().unwrap()
                }

                RequestKind::Metadata => controller.app.details[0]
                    .entry
                    .as_ref()
                    .unwrap()
                    .error
                    .as_ref()
                    .unwrap(),
                RequestKind::Totals => controller.app.details[0]
                    .totals
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap_err(),
                _ => unreachable!("native requests only"),
            };
            assert!(error.contains("visible panic"));
            assert!(!controller.app.details[0].counting);
            assert!(controller.app.panes[1].error.is_none());
        }
    }

    #[test]
    fn stale_worker_failures_cannot_replace_newer_requests() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = counting_controller(root.path());
        let metadata = controller.app.request_metadata(0).unwrap();
        let totals = controller.app.request_totals().unwrap();
        controller.app.request_totals().unwrap();
        assert!(
            !controller
                .app
                .complete_failure(&totals, "old count panic".into())
        );
        assert!(controller.app.details[0].counting);
        assert!(controller.app.details[0].totals.is_none());
        let listing = controller.app.request_listing(0, root.path().into());
        controller.app.request_listing(0, root.path().into());
        assert!(
            !controller
                .app
                .complete_failure(&listing, "old listing panic".into())
        );
        controller.app.details[0].generation += 1;
        assert!(
            !controller
                .app
                .complete_failure(&metadata, "old metadata panic".into())
        );
        let cached = controller.app.details[0].entry.as_ref().unwrap();
        assert_eq!(cached.path, metadata.path);
        assert!(cached.error.is_none());
        assert!(controller.app.details[0].canonical.is_none());
    }

    #[test]
    fn metadata_debounce_waits_for_the_active_visible_view_and_installs_native_results() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = counting_controller(root.path());
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        let mut pending = [None, None];
        assert!(schedule_metadata(&mut controller, &mut pool, &mut pending));
        let request = pending[0].as_ref().unwrap().0.clone();
        pending[0].as_mut().unwrap().1 = Instant::now() + Duration::from_secs(60);
        controller.app.popup = true;
        schedule_metadata(&mut controller, &mut pool, &mut pending);
        assert_eq!(pool.active_count(), 0);
        pending[0].as_mut().unwrap().1 = Instant::now() - Duration::from_secs(1);
        controller.app.popup = false;
        schedule_metadata(&mut controller, &mut pool, &mut pending);
        assert_eq!(pool.active_count(), 0);
        controller.app.popup = true;
        controller.app.active = 1;
        schedule_metadata(&mut controller, &mut pool, &mut pending);
        assert_eq!(pool.active_count(), 0);
        controller.app.active = 0;
        schedule_metadata(&mut controller, &mut pool, &mut pending);
        assert!(pending[0].is_none());
        assert_eq!(pool.active_count(), 1);
        collect_until_idle(&mut controller, &mut pool);
        let detail = &controller.app.details[0];
        assert_eq!(detail.entry.as_ref().unwrap().path, request.path);
        assert_eq!(
            detail.entry.as_ref().unwrap().kind,
            fs::EntryKind::Directory
        );
        assert_eq!(
            detail.canonical,
            Some(std::fs::canonicalize(request.local_path()).unwrap())
        );
        assert!(controller.app.details[1].entry.is_none());
        assert!(!controller.preferences_changed);
    }

    #[test]
    fn failed_native_canonicalization_finishes_the_pending_request() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = counting_controller(root.path());
        let request = controller.app.request_metadata(0).unwrap();
        assert!(controller.app.details[0].canonical_pending);
        std::fs::remove_dir_all(request.local_path()).unwrap();
        assert!(std::fs::canonicalize(request.local_path()).is_err());
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        pool.submit(request.clone());
        collect_until_idle(&mut controller, &mut pool);
        let detail = &controller.app.details[0];
        assert!(!detail.canonical_pending);
        assert!(detail.canonical.is_none());
        assert_eq!(detail.entry.as_ref().unwrap().path, request.path);
        assert!(detail.entry.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn collected_totals_update_the_requesting_pane_and_report_disappearing_roots() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = counting_controller(root.path());
        let snapshot = fs::list(
            root.path(),
            &IgnoreContext::isolated(),
            &AtomicBool::new(false),
        )
        .unwrap();
        controller.app.complete_listing(1, 1, Ok(snapshot));
        controller.app.panes[1].move_cursor(1, 20);
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        for pane in 0..2 {
            controller.app.active = pane;
            controller.app.request_metadata(pane).unwrap();
            pool.submit(controller.app.request_totals().unwrap());
        }
        controller.app.active = 0;
        collect_until_idle(&mut controller, &mut pool);
        for detail in &controller.app.details {
            let totals = detail.totals.as_ref().unwrap().as_ref().unwrap();
            assert_eq!((totals.files, totals.directories, totals.bytes), (1, 0, 4));
            assert!(!detail.counting);
        }
        let request = controller.app.request_totals().unwrap();
        std::fs::remove_dir_all(request.local_path()).unwrap();
        pool.submit(request);
        collect_until_idle(&mut controller, &mut pool);
        assert!(controller.app.details[0].totals.as_ref().unwrap().is_err());
        assert!(!controller.app.details[0].counting);
        assert_eq!(
            controller.app.details[1]
                .totals
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .bytes,
            4
        );
    }

    #[test]
    fn temporary_fuzzy_metadata_requests_clock_redraw_with_exact_listing_defaults() {
        let root = tempfile::tempdir().unwrap();
        let mut c = counting_controller(root.path());
        let g = ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 120, 24));
        c.dispatch(Action::Metadata, &g);
        c.app.metadata_formats[c.app.active]
            .as_mut()
            .unwrap()
            .toggle(Action::FuzzyTimestamps);
        c.app.now = std::time::SystemTime::UNIX_EPOCH;
        assert!(tick(&mut c.app, g.footer.width));
        assert!(c.app.panes.iter().all(|p| !p.fuzzy_timestamps));
        assert!(!c.preferences.fuzzy_timestamps && !c.preferences_changed);
    }

    #[test]
    fn closed_metadata_formats_do_not_request_clock_redraw() {
        let root = tempfile::tempdir().unwrap();
        let mut c = counting_controller(root.path());
        let g = ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 120, 24));
        c.dispatch(Action::Metadata, &g);
        c.app.metadata_formats[c.app.active]
            .as_mut()
            .unwrap()
            .toggle(Action::FuzzyTimestamps);
        c.dispatch(Action::Metadata, &g);
        c.app.now = std::time::SystemTime::UNIX_EPOCH;
        assert!(!tick(&mut c.app, g.footer.width));
    }

    pub(super) fn hold_first_count(
        pool: &mut Pool,
        expect_cancelled: bool,
    ) -> (mpsc::Receiver<()>, mpsc::SyncSender<()>, mpsc::Receiver<()>) {
        let (entered, running) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let (confirmed, stopped) = mpsc::sync_channel(1);
        let wait = Mutex::new(wait);
        let held = AtomicBool::new(false);
        pool.before_execute = Some(Arc::new(move |request, cancelled| {
            if request.kind == RequestKind::Totals
                && !held.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                entered.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                assert_eq!(
                    cancelled.load(std::sync::atomic::Ordering::Relaxed),
                    expect_cancelled
                );
                confirmed.send(()).unwrap();
            }
        }));
        (running, release, stopped)
    }

    #[test]
    fn cancel_signals_active_traversal_and_new_count_owns_the_lane() {
        let root = tempfile::tempdir().unwrap();
        let mut controller = counting_controller(root.path());
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        let (running, release, stopped) = hold_first_count(&mut pool, true);
        let geometry = ui::geometry(&controller.app, ratatui::layout::Rect::new(0, 0, 120, 24));
        let first = controller.dispatch(Action::Count, &geometry).pop().unwrap();
        pool.submit(first.clone());
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        controller.dispatch(Action::Cancel, &geometry);
        schedule_metadata(&mut controller, &mut pool, &mut [None, None]);
        release.send(()).unwrap();
        // Confirm Esc itself cancelled the worker before submit can also cancel it.
        stopped.recv_timeout(Duration::from_secs(10)).unwrap();
        let next = controller.dispatch(Action::Count, &geometry).pop().unwrap();
        pool.submit(next.clone());
        let old = pool.next(Duration::from_secs(10)).unwrap();
        assert_eq!(old.request.generation, first.generation);
        let Value::Totals(result) = old.value else {
            panic!("totals completion")
        };
        assert_eq!(result.as_ref().unwrap_err(), "inspection cancelled");
        assert!(!controller.app.complete_totals(&old.request, result));
        let fresh = pool.next(Duration::from_secs(10)).unwrap();
        let Value::Totals(result) = fresh.value else {
            panic!("totals completion")
        };
        assert_eq!(result.as_ref().unwrap().bytes, 4);
        assert!(controller.app.complete_totals(&fresh.request, result));
        assert!(
            !controller
                .app
                .complete_totals(&first, Ok(fs::Totals::default()))
        );
        assert_eq!(
            controller.app.details[0]
                .totals
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .bytes,
            4
        );
        assert_eq!(pool.active_count(), 0);
    }
}
