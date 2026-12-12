//! Authoritative pane state and pure transitions. No filesystem calls.
mod creation;
mod extensions;
mod metadata;
mod navigation;
mod notifications;
mod pane;
pub use metadata::MetadataFormat;
mod pattern;
mod policy;
mod refresh;
mod request;
pub use request::NavigationTarget;
pub use request::{Request, RequestKind};
mod remote;
pub(crate) mod transfer;
pub(crate) use remote::{Link, remote_entries};
mod selection;
mod status;
use crate::fs::{Entry, Snapshot, Totals};
pub use pane::{IgnoreMode, Pane, SelectionCounts};
pub use pattern::{
    PatternControl, PatternMode, PatternOperation, PatternPreview, PatternSelection,
};
pub use status::Status;
use std::path::PathBuf;

pub(crate) const WELCOME: &str = "Local files — ? for help, F9 / Alt+j for jobs";

/// Metadata cache shared by sidebar and popup for each pane.
#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub stale: Option<String>,
    pub generation: u64,
    pub path: Option<PathBuf>,
    pub entry: Option<Entry>,
    pub canonical: Option<PathBuf>,
    pub(crate) remote_canonical: Option<russh_sftp::protocol::SftpString>,
    pub(crate) remote_link_target: Option<russh_sftp::protocol::SftpString>,
    pub canonical_pending: bool,
    pub totals: Option<Result<Totals, String>>,
    pub totals_generation: u64,
    pub counting: bool,
}

/// Both panes remain alive when hidden or temporarily collapsed by width.
pub struct App {
    pub compound_extension_review: Option<crate::settings::compound_check::Review>,
    pub keep_filter_on_navigation: bool,
    pub relative_path_base: PathBuf,
    pub footer_workflow: Option<crate::path_copy::Workflow>,
    pub(crate) ssh_profiles: Vec<crate::ssh::profiles::Profile>,
    pub(crate) ssh_history: crate::ssh::history::History,
    pub(crate) ssh_dialog: Option<crate::ssh::dialog::Dialog>,
    pub path_picker: Option<crate::navigation::PathPicker>,
    pub path_pointer: Option<(u16, u16)>,
    pub notifications: crate::notifications::Notifications,
    pub(crate) transfer: transfer::TransferState,
    pub operations: crate::operations::State,
    pub panes: [Pane; 2],
    pub active: usize,
    pub dual: bool,
    pub maximized: bool,
    pub split_percent: u16,
    pub sidebar: bool,
    pub sidebar_left: bool,
    pub popup: bool,
    pub help: bool,
    pub context_help: Option<crate::input::ContextHelp>,
    pub help_picker: Option<crate::input::HelpPicker>,
    pub help_landing: Option<(crate::input::HelpTarget, std::time::SystemTime)>,
    pub pattern: Option<PatternSelection>,
    pub diagnostics: bool,
    pub diagnostics_scroll: u16,
    pub policy_menu: Option<crate::input::PolicyMenu>,
    pub view_menu: Option<usize>,
    pub profile_menu: Option<usize>,
    pub profile_choice: usize,
    pub profile_editor: crate::editor::Editor,
    pub profile_name: Option<String>,
    pub profile_error: Option<String>,
    pub profile_names: Vec<String>,
    pub metadata_presentation: crate::settings::MetadataPresentation,
    pub help_rows: Vec<crate::input::HelpEntry>,
    pub overlay_scroll: u16,
    pub metadata_scroll: u16,
    pub metadata_formats: [Option<MetadataFormat>; 2],
    pub status: Status,
    pub now: std::time::SystemTime,
    pub details: [Detail; 2],
}

impl App {
    /// Every invocation starts single-pane, with two independent original locations.
    pub fn new(path: PathBuf) -> Self {
        Self::with_locations([path.clone(), path])
    }

    pub(crate) fn with_locations(locations: [PathBuf; 2]) -> Self {
        Self {
            compound_extension_review: None,
            keep_filter_on_navigation: false,
            relative_path_base: locations[0].clone(),
            footer_workflow: None,
            ssh_profiles: Vec::new(),
            ssh_history: Default::default(),
            ssh_dialog: None,
            path_picker: None,
            path_pointer: None,
            notifications: Default::default(),
            transfer: Default::default(),
            operations: Default::default(),
            panes: locations.map(|path| Pane::new(Some(path))),
            active: 0,
            dual: false,
            maximized: false,
            split_percent: 50,
            sidebar: false,
            sidebar_left: false,
            popup: false,
            help: false,
            context_help: None,
            help_picker: None,
            help_landing: None,
            pattern: None,
            diagnostics: false,
            diagnostics_scroll: 0,
            policy_menu: None,
            view_menu: None,
            profile_menu: None,
            profile_choice: 0,
            profile_editor: Default::default(),
            profile_name: None,
            profile_error: None,
            profile_names: Vec::new(),
            metadata_presentation: crate::settings::MetadataPresentation::default(),
            help_rows: crate::input::Bindings::new(&Default::default())
                .expect("default bindings")
                .help_entries(),
            overlay_scroll: 0,
            metadata_scroll: 0,
            metadata_formats: [None; 2],
            status: Status::Welcome,
            now: std::time::SystemTime::now(),
            details: std::array::from_fn(|_| Detail::default()),
        }
    }

    /// Publish a meaningful message once for status, toast and session history.
    pub fn notify(&mut self, severity: crate::notifications::Severity, text: impl Into<String>) {
        let text = text.into();
        self.status = Status::Notice {
            text: text.clone(),
            severity,
        };
        self.notifications.notify(text, self.now, severity);
    }

    /// End the Help session without retaining picker, landing or document scroll.
    pub fn close_help(&mut self) {
        self.help = false;
        self.help_picker = None;
        self.help_landing = None;
        self.overlay_scroll = 0;
    }

    /// Effective Help entry shared by command hints and contextual Help.
    pub fn help_entry(&self, action: crate::input::Action) -> Option<&crate::input::HelpEntry> {
        self.help_rows.iter().find(|entry| entry.action == action)
    }

    /// Current display label for a browser action, independent of its input routing.
    pub fn shortcut(&self, action: crate::input::Action, preferred: &str) -> &str {
        self.help_entry(action)
            .and_then(|entry| entry.preferred_key(preferred))
            .unwrap_or("Unbound")
    }

    /// Full effective hint with the familiar alias first, preserving default status text.
    pub fn shortcut_hint(&self, action: crate::input::Action, preferred: &str) -> String {
        let Some(entry) = self.help_entry(action) else {
            return "Unbound".into();
        };
        let first = entry.preferred_key(preferred).unwrap_or("Unbound");
        std::iter::once(first)
            .chain(entry.keys.split(" / ").filter(|key| *key != first))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    /// Effective width never changes the user's requested layout.
    pub fn visible_panes(&self, width: u16) -> Vec<usize> {
        if self.dual && !self.maximized && width >= 80 {
            vec![0, 1]
        } else {
            vec![self.active]
        }
    }

    /// Request navigation; commit the location/history only on successful completion.
    pub fn request_listing(&mut self, pane: usize, path: PathBuf) -> Request {
        self.request_location(pane, path, RequestKind::Listing)
    }

    fn request_location(&mut self, pane: usize, path: PathBuf, kind: RequestKind) -> Request {
        let state = &mut self.panes[pane];
        if state.refresh_pending
            && (state.pending_navigation().is_some()
                || matches!(kind, RequestKind::ParentListing(_)))
        {
            self.status = "Deferred refresh cancelled by newer navigation".into();
        }
        state.reset_range();
        state.creation = None;
        state.generation += 1;
        state.pending = Some(path.clone());
        state.error = None;
        state.restoring = None;
        state.parent_restoring = None;
        state.listing = true;
        state.refresh_pending = false;
        Request {
            pane,
            generation: state.generation,
            path: Some(path),
            kind,
        }
    }

    /// Refresh explicitly, or defer once to the pending navigation's successful target.
    /// Failed or superseding navigation cancels that deferred intent.
    pub fn request_refresh(&mut self, pane: usize) -> Option<Request> {
        let state = self.panes.get_mut(pane)?;
        if state.is_remote() {
            return self.remote_refresh(pane);
        }
        if let Some(path) = state.pending_navigation() {
            self.status = format!("Refresh queued for {} after navigation", path.display()).into();
            state.refresh_pending = true;
            return None;
        }
        self.invalidate_listing_details(pane);
        self.request_reconciliation(pane)
    }

    /// Reconcile without stealing navigation or cancelling a scan or unchanged count.
    pub(crate) fn request_reconciliation(&mut self, pane: usize) -> Option<Request> {
        let state = self.panes.get_mut(pane)?;
        if state.is_remote() || state.pending_navigation().is_some() {
            return None;
        }
        state.refresh_pending = true;
        self.take_refresh(pane)
    }

    /// Start one deferred ordinary refresh after the current listing has completed.
    pub fn take_refresh(&mut self, pane: usize) -> Option<Request> {
        let state = self.panes.get_mut(pane)?;
        if !state.refresh_pending || state.listing || state.pending_navigation().is_some() {
            return None;
        }
        state.refresh_pending = false;
        if state.is_remote() {
            return self.remote_refresh(pane);
        }
        state.listing = true;
        state.generation += 1;
        state.parent_restoring = None;
        Some(Request {
            pane,
            generation: state.generation,
            path: state.path.clone(),
            kind: RequestKind::Listing,
        })
    }

    /// Reject stale or invalid pane results, retaining the last good listing on error.
    pub fn complete_listing(
        &mut self,
        pane: usize,
        generation: u64,
        result: Result<Snapshot, String>,
    ) -> bool {
        if pane >= self.panes.len() {
            return false;
        }
        let previous = self.listing_notices(pane);
        let state = &mut self.panes[pane];
        if state.is_remote() || generation != state.generation {
            return false;
        }
        let attempted = state.pending.take();
        state.listing = false;
        let accepted = match result {
            Ok(snapshot) => self.install_listing(pane, attempted, snapshot),
            Err(error) => {
                if attempted.is_some() {
                    state.creation = None;
                }
                if attempted.is_some() && state.refresh_pending {
                    state.refresh_pending = false;
                    self.status = "Deferred refresh cancelled because navigation failed".into();
                }
                state.restoring = None;
                state.parent_restoring = None;
                state.error = Some(format!(
                    "{}: {error}",
                    attempted.as_deref().unwrap_or(state.local_path()).display()
                ));
                self.invalidate_listing_details(pane);
                true
            }
        };
        if accepted {
            self.retain_listing_notices(pane, &previous);
        }
        accepted
    }

    fn install_listing(
        &mut self,
        pane: usize,
        attempted: Option<PathBuf>,
        snapshot: Snapshot,
    ) -> bool {
        let state = &mut self.panes[pane];
        if attempted
            .as_ref()
            .is_some_and(|path| path != &snapshot.path)
        {
            state.refresh_pending = false;
            self.status = "Navigation result rejected; deferred refresh cancelled".into();
            state.restoring = None;
            state.parent_restoring = None;
            return false;
        }
        if attempted.is_none() && !state.accepts_refresh(&snapshot) {
            state.error = Some("Directory identity changed or unavailable; reopen the directory to select a new context".into());
            self.invalidate_listing_details(pane);
            return true;
        }
        self.apply_listing(pane, attempted, snapshot)
    }

    fn reconcile_listing_details(&mut self, pane: usize, previous: Option<Entry>) {
        let state = &self.panes[pane];
        let unchanged = previous
            .zip(state.current())
            .is_some_and(|(old, fresh)| old.same_count_inputs(fresh));
        if !unchanged {
            self.invalidate_listing_details(pane);
        } else if let Some(entry) = self.details[pane].entry.as_mut() {
            entry.accessed = state.current().unwrap().accessed;
        }
    }

    fn invalidate_listing_details(&mut self, pane: usize) {
        if pane == self.active {
            self.metadata_scroll = 0;
            if self.popup {
                self.overlay_scroll = 0;
            }
        }
        let detail = &mut self.details[pane];
        detail.stale = self.panes[pane].error.clone();
        detail.generation += 1;
        detail.entry = None;
        detail.canonical = None;
        detail.remote_canonical = None;
        detail.remote_link_target = None;
        detail.canonical_pending = false;
        detail.totals = None;
        detail.totals_generation += 1;
        detail.counting = false;
    }

    /// Coalesce metadata work by current native path and selection generation.
    pub fn request_metadata(&mut self, pane: usize) -> Option<Request> {
        if self.panes[pane].error.is_some() {
            return None;
        }
        if self.panes[pane].is_remote() {
            return self.request_remote_metadata(pane);
        }
        let entry = self.panes[pane].current();
        let path = entry.and_then(|entry| entry.path.clone());
        let detail = &mut self.details[pane];
        if path == detail.path && (detail.entry.is_some() || path.is_none()) {
            return None;
        }
        if pane == self.active && path != detail.path {
            self.metadata_scroll = 0;
        }
        detail.generation += 1;
        detail.path = path.clone();
        detail.entry = entry.cloned();
        detail.canonical = None;
        detail.canonical_pending = path.is_some();
        detail.totals = None;
        detail.totals_generation += 1;
        detail.counting = false;
        path.map(|path| Request {
            pane,
            generation: detail.generation,
            path: Some(path),
            kind: RequestKind::Metadata,
        })
    }

    /// A late selection result cannot overwrite another entry's metadata.
    pub fn complete_metadata(
        &mut self,
        request: &Request,
        entry: Entry,
        canonical: Option<PathBuf>,
    ) -> bool {
        if !self.detail_matches(request) {
            return false;
        }
        let detail = &mut self.details[request.pane];
        detail.entry = Some(entry);
        detail.canonical = canonical;
        detail.canonical_pending = false;
        true
    }

    pub(crate) fn detail_matches(&self, request: &Request) -> bool {
        self.details.get(request.pane).is_some_and(|detail| {
            detail.generation == request.generation
                && detail.path.as_ref() == request.native_path()
                && self.panes[request.pane]
                    .current()
                    .is_some_and(|entry| entry.path == request.path)
        })
    }

    /// Navigate session history without consuming an entry until the read succeeds.
    pub fn history(&mut self, forward: bool) -> Option<Request> {
        let pane = &self.panes[self.active];
        if pane.is_remote() {
            return self.remote_history(forward);
        }
        let visit = if forward {
            pane.forward.last()
        } else {
            pane.back.last()
        }?
        .clone();
        let request = self.request_listing(self.active, visit.path.clone());
        self.panes[self.active].restoring = Some(visit);
        self.panes[self.active].history_forward = forward;
        Some(request)
    }

    /// Start an explicit count using a generation independent of metadata loading.
    pub fn request_totals(&mut self) -> Option<Request> {
        let pane = self.active;
        if self.panes[pane].is_remote() || self.panes[pane].error.is_some() {
            return None;
        }
        let entry = self.panes[pane].current()?;
        if !entry.may_recurse() {
            return None;
        }
        let detail = &mut self.details[pane];
        detail.totals_generation += 1;
        detail.counting = true;
        detail.totals = None;
        Some(Request {
            pane,
            generation: detail.totals_generation,
            path: entry.path.clone(),
            kind: RequestKind::Totals,
        })
    }

    /// Ignore old/cancelled count results even if the cursor returns to the same path.
    pub fn complete_totals(&mut self, request: &Request, result: Result<Totals, String>) -> bool {
        if !self.panes.get(request.pane).is_some_and(|pane| {
            pane.current()
                .is_some_and(|entry| entry.path == request.path)
        }) {
            return false;
        }
        let Some(detail) = self.details.get_mut(request.pane) else {
            return false;
        };
        if detail.totals_generation != request.generation
            || detail.path.as_ref() != request.native_path()
        {
            return false;
        }
        detail.counting = false;
        let message = match &result {
            Err(error) => Some(format!("{}: {error}", request.local_path().display())),
            Ok(totals) if !totals.errors.is_empty() => Some(format!(
                "{}: incomplete totals: {}",
                request.local_path().display(),
                totals.errors.join("; ")
            )),
            _ => None,
        };
        if let Some(message) = message {
            self.notifications
                .notify(message, self.now, crate::notifications::Severity::Warning);
        }
        detail.totals = Some(result);
        true
    }

    /// Report worker failures through the same generation checks as successful work.
    pub fn complete_failure(&mut self, request: &Request, error: String) -> bool {
        match request.kind {
            RequestKind::SftpListing(_) | RequestKind::SftpActivate(_) => {
                self.complete_sftp(request, Err(error))
            }
            RequestKind::SftpIgnore { .. } => self.complete_sftp_ignore(request, Err(error)),
            RequestKind::SftpMetadata(_) => self.complete_remote_metadata(request, Err(error)),
            RequestKind::Listing | RequestKind::ParentListing(_) => {
                self.complete_listing(request.pane, request.generation, Err(error))
            }
            RequestKind::ParentIdentity => self.complete_parent_identity(request, None),
            RequestKind::Totals => self.complete_totals(request, Err(error)),
            RequestKind::Metadata => {
                if !self.detail_matches(request) {
                    return false;
                }
                // Ordinary inspection diagnostics arrive in Entry.error via complete_metadata.
                let mut entry = self.panes[request.pane].current().unwrap().clone();
                self.notifications.notify(
                    format!("{}: {error}", request.local_path().display()),
                    self.now,
                    crate::notifications::Severity::Error,
                );
                entry.error = Some(error);
                self.complete_metadata(request, entry, None)
            }
        }
    }

    /// Cancel counts in state immediately; the worker cooperatively stops traversal.
    pub fn cancel_totals(&mut self) {
        let detail = &mut self.details[self.active];
        if !detail.counting {
            return;
        }
        detail.totals_generation += 1;
        detail.counting = false;
        detail.totals = None;
    }
}
