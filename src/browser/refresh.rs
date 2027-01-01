//! Apply read-only worker completions and avoid redraws for unchanged listings.
use super::{App, Controller, Duration, NativeTerminal, Pool, Theme, Value, io, ui};

#[cfg(test)]
mod tests;

pub(super) fn tick(app: &mut App, width: u16) -> bool {
    let now = std::time::SystemTime::now();
    let elapsed = now.duration_since(app.now).unwrap_or(Duration::MAX);
    if elapsed < Duration::from_secs(1) {
        return false;
    }
    app.now = now;
    let help_expired = app.help_landing.is_some_and(|(_, until)| now >= until);
    if help_expired {
        app.help_landing = None;
    }
    help_expired
        || app.notifications.open
        || app.operations.active()
        || app.panes.iter().any(|pane| pane.fuzzy_timestamps)
        || ((app.popup || app.sidebar_visible(width)) && app.metadata_format(true).fuzzy_timestamps)
}

pub(super) fn collect(controller: &mut Controller, pool: &mut Pool, input_pending: bool) -> bool {
    let mut changed = super::ssh::collect(controller, pool, input_pending);
    for _ in 0..6 {
        let Some(completion) = pool.next(Duration::ZERO) else {
            break;
        };
        changed |= apply_completion(controller, pool, completion);
    }
    for (pane, state) in controller.app.panes.iter_mut().enumerate() {
        let waiting = state.listing && state.is_remote() && pool.sftp_listing_waits_for_bulk(pane);
        changed |= std::mem::replace(&mut state.waiting_for_sftp_slot, waiting) != waiting;
    }
    changed
}

fn apply_completion(
    controller: &mut Controller,
    pool: &Pool,
    completion: crate::workers::Completion,
) -> bool {
    let request = completion.request;
    let app = &mut controller.app;
    match completion.value {
        Value::Cancelled => false,
        Value::Listing(result) => {
            let pane = request.pane;
            let before = listing_presentation(app, pane);
            app.complete_listing(pane, request.generation, result);
            before != listing_presentation(app, pane)
        }
        Value::SftpListing(result) => apply_sftp_listing(app, pool, &request, result),
        Value::SftpFile => app.complete_sftp_file(&request),
        Value::SftpMetadata(result) => app.complete_remote_metadata(&request, result),
        Value::SftpIgnored(excluded) => app.complete_sftp_ignore(&request, Ok(excluded)),
        Value::ParentIdentity(identity) => app.complete_parent_identity(&request, identity),
        Value::Metadata(entry, canonical) => app.complete_metadata(&request, *entry, canonical),
        Value::Totals(result) => app.complete_totals(&request, result),
        Value::Failed(error) => app.complete_failure(&request, error),
    }
}

fn apply_sftp_listing(
    app: &mut App,
    pool: &Pool,
    request: &crate::app::Request,
    result: Result<Vec<crate::fs::Entry>, String>,
) -> bool {
    let success = result.is_ok();
    let applied = app.complete_sftp(request, result);
    if success && applied {
        pool.discover_ssh(request.pane);
    }
    applied
}

#[derive(Debug, PartialEq)]
struct ListingPresentation {
    installs: u64,
    error: Option<String>,
    accessed: Option<std::time::SystemTime>,
    pattern_listing: bool,
    cursor: Option<std::path::PathBuf>,
}

fn listing_presentation(app: &App, pane: usize) -> Option<ListingPresentation> {
    let state = app.panes.get(pane)?;
    let detail = app.details.get(pane)?;
    Some(ListingPresentation {
        installs: state.listing_installs,
        error: state.error.clone(),
        accessed: detail.entry.as_ref().and_then(|e| e.accessed),
        pattern_listing: app.pattern.as_ref().is_some_and(|state| state.pane == pane)
            && state.listing,
        cursor: state.cursor.clone(),
    })
}

/// Geometry and cursor shape come from the same completed frame.
pub(super) struct Renderer {
    pub geometry: ui::Geometry,
    shape: Option<bool>,
}
impl Renderer {
    pub fn new(geometry: ui::Geometry) -> Self {
        Self {
            geometry,
            shape: None,
        }
    }
    pub fn draw(
        &mut self,
        terminal: &mut NativeTerminal,
        app: &mut App,
        theme: &Theme,
    ) -> io::Result<()> {
        ui::prepare_notifications(app, terminal.size()?.into());
        terminal.draw(|frame| {
            self.geometry = ui::render(frame, app, theme);
        })?;
        let shape = ui::editing_cursor(app, &self.geometry).map(|c| c.overwrite);
        if self.shape != shape {
            crate::terminal::cursor_style(terminal, shape)?;
            self.shape = shape;
        }
        Ok(())
    }
}
