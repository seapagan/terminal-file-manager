use crate::{
    clipboard::runtime::{Completion, Runtime},
    input::Controller,
    notifications::Severity,
    workers::Pool,
};

pub(super) fn collect(c: &mut Controller, runtime: &mut Runtime) -> bool {
    let Some(result) = runtime.poll(&mut std::io::stdout().lock()) else {
        return false;
    };
    let message = result.and_then(|done| apply(c, done));
    match message {
        Ok(Some(message)) => c.app.status = message.into(),
        Ok(None) => return false,
        Err(error) => c.app.notify(Severity::Error, error),
    }
    true
}

pub(super) fn shutdown(c: &mut Controller, runtime: &mut Runtime) -> std::io::Result<()> {
    let Some(result) = runtime.shutdown(
        &mut std::io::stdout().lock(),
        std::time::Duration::from_secs(4),
    ) else {
        return Ok(());
    };
    result
        .and_then(|done| apply(c, done))
        .map(|message| {
            if let Some(message) = message {
                c.app.status = message.into();
            }
        })
        .map_err(std::io::Error::other)
}

fn apply(c: &mut Controller, done: Completion) -> Result<Option<String>, String> {
    match done {
        Completion::Message(message) => Ok(Some(message)),
        Completion::Base(request) => request.apply(&mut c.app).map(Some),
        Completion::Cancelled => Ok(None),
    }
}

pub(super) fn submit(c: &mut Controller, runtime: &mut Runtime, pool: &Pool) {
    if let Some(request) = c.path_base_request.take() {
        let started = match request.sftp_validation_pane() {
            Some(pane) => runtime.start_base_checked(request, pool.sftp_directory_check(pane)),
            None => runtime.start_base(request),
        };
        if let Err(error) = started {
            c.app.status = error.into();
        }
    }
    let Some(request) = c.path_copy_request.take() else {
        return;
    };
    let scope = request.scope.clone();
    let fallback = c.preferences.clipboard.osc52_fallback;
    let started = match request.sftp_validation_pane() {
        Some(pane) => runtime.start_checked(request, fallback, pool.sftp_directory_check(pane)),
        None => runtime.start(request, fallback),
    };
    match started {
        Ok(()) => c.app.status = format!("Copying {scope} to clipboard…").into(),
        Err(error) => c.app.status = error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use std::time::{Duration, Instant};

    fn controller(path: &std::path::Path) -> Controller {
        let mut app = crate::app::App::new(path.into());
        let listing = crate::fs::list(path, &Default::default(), &Default::default()).unwrap();
        app.complete_listing(0, 1, Ok(listing));
        Controller::new(
            app,
            crate::input::Bindings::new(&Default::default()).unwrap(),
            Default::default(),
        )
    }

    #[test]
    fn browser_submits_base_work_and_applies_only_a_current_result() {
        let root = tempfile::tempdir().unwrap();
        let pool = Pool::new(crate::fs::IgnoreContext::isolated()).unwrap();
        for stale in [false, true] {
            let mut c = controller(root.path());
            let original = root.path().join("original");
            c.app.relative_path_base = original.clone();
            for key in ['y', 's'] {
                let geometry =
                    crate::ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 120, 24));
                c.handle(
                    Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE)),
                    &geometry,
                    Default::default(),
                );
            }
            assert_eq!(c.app.relative_path_base, original);
            assert!(c.path_copy_request.is_none());
            let mut runtime = Runtime::default();
            submit(&mut c, &mut runtime, &pool);
            assert!(c.path_base_request.is_none());
            if stale {
                c.app.request_listing(0, root.path().join("elsewhere"));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !collect(&mut c, &mut runtime) {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert_eq!(
                c.app.relative_path_base,
                if stale { original } else { root.path().into() }
            );
            assert!(!runtime.busy());
            assert!(c.path_copy_request.is_none());
        }
    }
}
