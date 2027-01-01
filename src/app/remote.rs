//! SFTP destinations and completion state for the shared pane.
use super::{App, Pane, Request, RequestKind, navigation::record_visit};
use crate::{
    fs::{Entry, EntryKind},
    navigation::remote_parent,
};
use russh_sftp::{client::fs::DirEntry, protocol::SftpString};
use std::collections::HashSet;

mod ignore;
mod recovery;
pub(crate) use recovery::Link;

pub(super) struct Location {
    local: Box<Pane>,
    link: Link,
    endpoint: Option<crate::ssh::endpoint::Endpoint>,
    identity: Option<crate::ssh::FilesystemIdentity>,
    relative_base: SftpString,
    path: SftpString,
    pub cursor: Option<SftpString>,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    pending: Option<Navigation>,
    refresh_ignore: bool,
    ignore_load: ignore::Load,
}

#[derive(Clone)]
struct Visit {
    path: SftpString,
    cursor: Option<SftpString>,
    scroll: usize,
}

struct Navigation {
    target: SftpString,
    restore: Option<Visit>,
    forward: Option<bool>,
}

impl App {
    /// Install the initial listing in the selected pane.
    pub(crate) fn install_sftp(
        &mut self,
        id: usize,
        path: SftpString,
        entries: impl Iterator<Item = DirEntry>,
        endpoint: crate::ssh::endpoint::Endpoint,
        identity: crate::ssh::FilesystemIdentity,
    ) {
        self.install_remote_rows(id, path, remote_entries(entries));
        self.identify_sftp(id, endpoint, identity);
    }

    fn install_remote_rows(&mut self, id: usize, path: SftpString, entries: Vec<Entry>) {
        let previous = &mut self.panes[id];
        let mut pane = Pane::new(None);
        pane.generation = previous.generation + 1;
        pane.context = previous.context + 1;
        pane.profile.clone_from(&previous.profile);
        pane.profile_modified = previous.profile_modified;
        pane.listing = false;
        pane.listing_installs = 1;
        pane.entries = entries;
        let view = crate::view::ViewSettings::capture(previous);
        let mut previous = std::mem::replace(previous, pane);
        let local = previous
            .remote
            .take()
            .map_or_else(|| Box::new(previous), |remote| remote.local);
        self.panes[id].remote = Some(Location {
            local,
            link: Link::Online,
            endpoint: None,
            identity: None,
            relative_base: path.clone(),
            cursor: remote_parent(path.as_bytes()).map(SftpString::from),
            path,
            back: Vec::new(),
            forward: Vec::new(),
            pending: None,
            refresh_ignore: false,
            ignore_load: ignore::Load::Pending,
        });
        view.apply(&mut self.panes[id]);
        self.clear_replaced_details(id);
        self.close_path_picker_for(id);
    }

    pub(crate) fn identify_sftp(
        &mut self,
        id: usize,
        endpoint: crate::ssh::endpoint::Endpoint,
        identity: crate::ssh::FilesystemIdentity,
    ) {
        let location = self.panes[id].remote.as_mut().expect("SSH pane");
        location.endpoint = Some(endpoint);
        location.identity = Some(identity);
    }

    pub(crate) fn leave_sftp(&mut self, id: usize) -> Option<Request> {
        let pane = &mut self.panes[id];
        let mut local = *pane.remote.take()?.local;
        local.generation = pane.generation + 1;
        if local.context != 0 {
            local.context += 1;
        }
        local.pending = None;
        local.restoring = None;
        local.parent_restoring = None;
        local.creation = None;
        local.listing = false;
        self.panes[id] = local;
        self.clear_replaced_details(id);
        self.close_path_picker_for(id);
        if self.active == id {
            self.sidebar = self.panes[id].sidebar;
        }
        self.request_reconciliation(id)
    }

    pub(super) fn request_remote_metadata(&mut self, id: usize) -> Option<Request> {
        let entry = self.panes[id].current();
        if entry.and_then(Entry::remote_path)
            == self.details[id].entry.as_ref().and_then(Entry::remote_path)
        {
            return None;
        }
        let entry = entry.cloned();
        self.clear_replaced_details(id);
        self.details[id].entry = entry;
        if self.active == id {
            self.metadata_scroll = 0;
        }
        if self.panes[id].ssh_link() != Some(Link::Online) {
            return None;
        }
        let detail = &mut self.details[id];
        let path = detail.entry.as_ref()?.remote_path()?;
        detail.canonical_pending = true;
        Some(Request {
            pane: id,
            generation: detail.generation,
            path: None,
            kind: RequestKind::SftpMetadata(SftpString::from(path)),
        })
    }

    pub(crate) fn metadata_request_current(&self, request: &Request) -> bool {
        match &request.kind {
            RequestKind::Metadata => self.detail_matches(request),
            RequestKind::SftpMetadata(path) => {
                self.details.get(request.pane).is_some_and(|detail| {
                    detail.generation == request.generation
                        && self.panes[request.pane].ssh_link() == Some(Link::Online)
                        && self.panes[request.pane]
                            .current()
                            .and_then(|entry| entry.remote.as_ref())
                            .is_some_and(|remote| remote.path == *path)
                })
            }
            _ => false,
        }
    }

    pub(crate) fn complete_remote_metadata(
        &mut self,
        request: &Request,
        result: Result<crate::ssh::SftpMetadata, String>,
    ) -> bool {
        if !self.metadata_request_current(request) {
            return false;
        }
        let pane = &self.panes[request.pane];
        let detail = &mut self.details[request.pane];
        let Some(entry) = pane.current() else {
            return false;
        };
        let Some(remote) = entry.remote.as_ref() else {
            return false;
        };
        detail.canonical_pending = false;
        match result {
            Ok(inspected) => {
                let mut fresh = Entry::from_sftp_metadata(
                    remote.path.clone(),
                    remote.name.clone(),
                    inspected.attributes,
                    remote.order,
                );
                fresh.ignored = entry.ignored;
                detail.entry = Some(fresh);
                detail.remote_canonical = inspected.canonical;
                detail.remote_link_target = inspected.link_target;
            }
            Err(error) => {
                let mut entry = entry.clone();
                entry.error = Some(error);
                detail.entry = Some(entry);
            }
        }
        true
    }

    fn clear_replaced_details(&mut self, id: usize) {
        let detail = &mut self.details[id];
        *detail = super::Detail {
            generation: detail.generation + 1,
            totals_generation: detail.totals_generation + 1,
            ..Default::default()
        };
    }

    pub(crate) fn request_remote_entry(
        &mut self,
        pane: usize,
        path: SftpString,
    ) -> Option<Request> {
        self.request_remote(pane, RequestKind::SftpListing(path), None, None)
    }

    pub(crate) fn request_remote_activation(
        &mut self,
        pane: usize,
        path: SftpString,
        kind: EntryKind,
    ) -> Option<Request> {
        let request = if kind == EntryKind::Directory {
            RequestKind::SftpListing(path)
        } else {
            RequestKind::SftpActivate(path)
        };
        self.request_remote(pane, request, None, None)
    }

    pub(super) fn remote_parent(&mut self) -> Option<Request> {
        let pane = self.active;
        let state = &self.panes[pane];
        let remote = state.remote.as_ref()?;
        let target = SftpString::from(remote_parent(remote.path.as_bytes())?);
        let saved = remote
            .back
            .iter()
            .rev()
            .chain(remote.forward.iter().rev())
            .find(|visit| visit.path == target);
        let restore = Visit {
            path: target.clone(),
            cursor: Some(remote.path.clone()),
            scroll: saved.map_or(0, |visit| visit.scroll),
        };
        self.request_remote(pane, RequestKind::SftpListing(target), Some(restore), None)
    }

    pub(super) fn remote_history(&mut self, forward: bool) -> Option<Request> {
        let pane = self.active;
        let remote = self.panes[pane].remote.as_ref()?;
        let visit = if forward {
            remote.forward.last()
        } else {
            remote.back.last()
        }?
        .clone();
        self.request_remote(
            pane,
            RequestKind::SftpListing(visit.path.clone()),
            Some(visit),
            Some(forward),
        )
    }

    pub(super) fn remote_refresh(&mut self, pane: usize) -> Option<Request> {
        let state = &mut self.panes[pane];
        let remote = state.remote.as_mut()?;
        if remote.pending.is_some() {
            state.refresh_pending = true;
            return None;
        }
        remote.refresh_ignore = true;
        let path = remote.path.clone();
        self.request_remote_entry(pane, path)
    }

    fn request_remote(
        &mut self,
        pane: usize,
        kind: RequestKind,
        restore: Option<Visit>,
        forward: Option<bool>,
    ) -> Option<Request> {
        if let Some(message) = self.panes[pane].ssh_link().and_then(Link::unavailable) {
            self.status = message.into();
            return None;
        }
        let state = &mut self.panes[pane];
        let remote = state.remote.as_mut().expect("remote pane");
        if kind.sftp_path() != Some(&remote.path) {
            state.creation = None;
        }
        if matches!(&kind, RequestKind::SftpListing(_)) {
            remote.ignore_load = ignore::Load::Pending;
        }
        state.generation += 1;
        state.listing = true;
        state.refresh_pending = false;
        remote.pending = Some(Navigation {
            target: kind.sftp_path().expect("remote listing target").clone(),
            restore,
            forward,
        });
        Some(Request {
            pane,
            generation: state.generation,
            path: None,
            kind,
        })
    }

    /// Install a result only if it still belongs to the pane's current request.
    pub fn complete_sftp(&mut self, request: &Request, result: Result<Vec<Entry>, String>) -> bool {
        let Some((path, navigation)) = self.finish_sftp(request) else {
            return false;
        };
        let state = &mut self.panes[request.pane];
        match result {
            Ok(entries) => {
                if entries.is_empty() {
                    state.warnings.clear();
                }
                let creation = state.take_creation(state.remote_path() == Some(path.as_bytes()));
                state.install_remote(navigation, entries, self.keep_filter_on_navigation);
                // In Hide mode the visible rows are provisional until ignore discovery finishes.
                if state.ignore == super::IgnoreMode::Hide && !state.entries.is_empty() {
                    state.defer_creation(creation);
                } else {
                    state.restore_creation(creation);
                }
                self.clear_replaced_details(request.pane);
            }
            Err(error) => self.notify_sftp_failure(request.pane, path, error),
        }
        self.close_stale_path_picker(request.pane);
        true
    }

    /// Finish regular-file activation without changing location or history.
    pub fn complete_sftp_file(&mut self, request: &Request) -> bool {
        if self.finish_sftp(request).is_none() {
            return false;
        }
        self.status = "The file viewer is not available yet.".into();
        true
    }

    fn finish_sftp<'a>(&mut self, request: &'a Request) -> Option<(&'a SftpString, Navigation)> {
        let state = self.panes.get_mut(request.pane)?;
        if state.generation != request.generation {
            return None;
        }
        let path = request.kind.sftp_path()?;
        let remote = state.remote.as_mut()?;
        let navigation = remote.pending.take_if(|pending| &pending.target == path)?;
        state.listing = false;
        Some((path, navigation))
    }

    fn notify_sftp_failure(&mut self, pane: usize, path: &SftpString, error: String) {
        let previous = self.listing_notices(pane);
        let state = &mut self.panes[pane];
        state.refresh_pending &= state.remote_path() == Some(path.as_bytes());
        let path = crate::ui::clean(&String::from_utf8_lossy(path.as_bytes()));
        state.error = Some(format!("{path}: {error}"));
        self.invalidate_listing_details(pane);
        self.retain_listing_notices(pane, &previous);
    }
}

type AuthenticatedLocation<'a> = (
    &'a crate::ssh::endpoint::Endpoint,
    &'a crate::ssh::FilesystemIdentity,
    &'a [u8],
);

impl Pane {
    fn authenticated_location(&self) -> Option<AuthenticatedLocation<'_>> {
        let remote = self.remote.as_ref()?;
        if remote.link != Link::Online || self.error.is_some() {
            return None;
        }
        Some((
            remote.endpoint.as_ref()?,
            remote.identity.as_ref()?,
            remote.path.as_bytes(),
        ))
    }

    pub(crate) fn sftp_operation_location(&self) -> std::io::Result<AuthenticatedLocation<'_>> {
        self.authenticated_location()
            .filter(|_| !self.listing && self.remote.as_ref().is_some_and(|r| r.pending.is_none()))
            .ok_or_else(|| std::io::Error::other("Wait for a current authenticated SFTP listing"))
    }

    // A Jobs retry can overlap the failed attempt's refresh, but never follow navigation.
    pub(crate) fn sftp_creation_location(&self) -> Option<AuthenticatedLocation<'_>> {
        let remote = self.remote.as_ref()?;
        let same_directory = match &remote.pending {
            Some(request) => request.target == remote.path,
            None => !self.listing,
        };
        self.authenticated_location().filter(|_| same_directory)
    }

    pub(crate) fn sftp_operation_refresh(&self, plan: &crate::operations::Plan) -> bool {
        let Some(remote) = &self.remote else {
            return false;
        };
        let (Some(endpoint), Some(identity)) = (&remote.endpoint, &remote.identity) else {
            return false;
        };
        let pending = remote.pending.as_ref().map(|request| &request.target);
        std::iter::once(&remote.path)
            .chain(pending)
            .any(|directory| {
                crate::operations::SftpPath::new(
                    endpoint.clone(),
                    identity.clone(),
                    directory.as_bytes(),
                )
                .is_ok_and(|path| plan.affects_sftp_directory(&path))
            })
    }

    pub(crate) fn ssh_endpoint(&self) -> Option<&crate::ssh::endpoint::Endpoint> {
        self.remote.as_ref()?.endpoint.as_ref()
    }

    pub(crate) fn shares_sftp_context(&self, other: &Self) -> bool {
        self.remote
            .as_ref()
            .zip(other.remote.as_ref())
            .is_some_and(|(left, right)| {
                left.endpoint.is_some()
                    && left.endpoint == right.endpoint
                    && left.identity.is_some()
                    && left.identity == right.identity
            })
    }

    pub(crate) fn sftp_relative_base(&self) -> Option<&SftpString> {
        Some(&self.remote.as_ref()?.relative_base)
    }

    pub(crate) fn set_sftp_relative_base(&mut self, path: SftpString) {
        self.remote.as_mut().expect("SSH pane").relative_base = path;
    }

    /// Whether this pane displays an SFTP location.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Directory path as sent by SFTP, without native path interpretation.
    pub fn remote_path(&self) -> Option<&[u8]> {
        self.remote
            .as_ref()
            .map(|location| location.path.as_bytes())
    }

    pub(super) fn remote_parent_path(&self) -> Option<&[u8]> {
        remote_parent(self.remote_path()?)
    }

    pub(super) fn remote_row_path(&self, row: usize) -> Option<SftpString> {
        if self.has_parent() && row == 0 {
            return self.remote_parent_path().map(SftpString::from);
        }
        let entry = self
            .visible
            .get(row.checked_sub(usize::from(self.has_parent()))?)?;
        self.entries[*entry]
            .remote
            .as_ref()
            .map(|entry| entry.path.clone())
    }

    fn install_remote(&mut self, navigation: Navigation, entries: Vec<Entry>, keep_filter: bool) {
        let previous = self.cursor_index().unwrap_or(0);
        let remote = self.remote.as_mut().expect("remote pane");
        remote.link = Link::Online;
        remote.ignore_load = ignore::Load::Pending;
        let navigating = remote.path != navigation.target;
        if navigating {
            self.warnings.clear();
            self.context += 1;
            self.remote_marks.clear();
            self.range = None;
            let visit = Visit {
                path: remote.path.clone(),
                cursor: remote.cursor.clone(),
                scroll: self.scroll,
            };
            record_visit(
                &mut remote.back,
                &mut remote.forward,
                visit,
                navigation.forward,
            );
            remote.path = navigation.target;
            remote.cursor = remote_parent(remote.path.as_bytes()).map(SftpString::from);
            self.scroll = 0;
            if !keep_filter {
                self.filter.clear();
            }
        }
        if let Some(visit) = navigation.restore {
            remote.cursor = visit.cursor;
            self.scroll = visit.scroll;
        }
        self.entries = entries;
        if !self.remote_marks.is_empty() {
            self.remote_marks = self
                .entries
                .iter()
                .filter_map(|entry| entry.remote.as_ref())
                .filter(|remote| self.remote_marks.contains(&remote.path))
                .map(|remote| remote.path.clone())
                .collect();
        }
        self.reconcile_range();
        self.error = None;
        self.listing_installs += 1;
        self.sort.apply(&mut self.entries);
        self.refilter_at(if navigating { 0 } else { previous });
    }
}

pub(crate) fn remote_entries(entries: impl Iterator<Item = DirEntry>) -> Vec<Entry> {
    entries
        .enumerate()
        .map(|(order, entry)| Entry::from_sftp(entry, order))
        .collect()
}

#[cfg(test)]
mod tests;
