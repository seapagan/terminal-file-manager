//! Inclusive visible ranges never take ownership of independent marks.
use super::{NavigationTarget, Pane, pane::same_object};
use crate::fs::{Entry, Identity};
use std::{collections::HashSet, path::PathBuf};

pub(super) struct RangeSelection {
    anchor: NavigationTarget,
    identity: Option<Identity>,
    added: HashSet<NavigationTarget>,
}

impl Pane {
    pub(super) fn reconcile_range(&mut self) {
        let Some(mut range) = self.range.take() else {
            return;
        };
        range.added.retain(|path| self.has_mark(path));
        if self
            .entries
            .iter()
            .any(|entry| matching_anchor(&range, entry))
        {
            self.range = Some(range);
        }
    }

    pub(crate) fn marked(&self, entry: &Entry) -> bool {
        if let Some(path) = entry.native_path() {
            self.marks.contains_key(path)
        } else {
            entry
                .remote
                .as_ref()
                .is_some_and(|r| self.remote_marks.contains(&r.path))
        }
    }

    fn has_mark(&self, path: &NavigationTarget) -> bool {
        match path {
            NavigationTarget::Native(path) => self.marks.contains_key(path),
            NavigationTarget::Sftp(path) => self.remote_marks.contains(path),
        }
    }

    pub(super) fn remove_mark(&mut self, path: &NavigationTarget) -> bool {
        match path {
            NavigationTarget::Native(path) => self.marks.remove(path).is_some(),
            NavigationTarget::Sftp(path) => self.remote_marks.remove(path),
        }
    }

    pub(super) fn add_mark(&mut self, target: NavigationTarget, identity: Option<Identity>) {
        match target {
            NavigationTarget::Native(path) => {
                if let Some(identity) = identity {
                    self.marks.insert(path, identity);
                }
            }
            NavigationTarget::Sftp(path) => {
                self.remote_marks.insert(path);
            }
        }
    }

    pub(super) fn clear_marks(&mut self) {
        self.marks.clear();
        self.remote_marks.clear();
    }

    pub(crate) fn mark_count(&self) -> usize {
        self.marks.len() + self.remote_marks.len()
    }

    /// Toggle the cursor's mark.
    pub fn toggle_mark(&mut self) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.reset_range();
        if let Some((path, identity)) = self
            .current()
            .and_then(|entry| Some((entry.path_target()?, entry.identity.clone())))
            && !self.remove_mark(&path)
        {
            self.add_mark(path, identity);
        }
    }

    /// Mark only the current visible working set.
    pub fn select_all(&mut self) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.reset_range();
        for index in 0..self.visible.len() {
            if let Some((path, identity)) = self.entries[self.visible[index]].mark_target() {
                self.add_mark(path, identity);
            }
        }
    }

    /// Clear visible marks, preserving marks excluded by the current filter.
    pub fn clear_visible(&mut self) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.reset_range();
        for index in 0..self.visible.len() {
            if let Some(path) = self.entries[self.visible[index]].path_target() {
                self.remove_mark(&path);
            }
        }
    }

    /// End range ownership without removing any current marks.
    pub fn reset_range(&mut self) {
        self.range = None;
    }

    /// Ordinary movement/click starts a new gesture at this pane's native cursor.
    pub fn anchor_range(&mut self) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        let identity = self
            .current()
            .filter(|entry| entry.error.is_none())
            .and_then(|entry| entry.identity.clone());
        self.range = self
            .current()
            .and_then(Entry::path_target)
            .map(|anchor| RangeSelection {
                anchor,
                identity,
                added: HashSet::new(),
            });
    }

    /// Extend or shrink the current visible range, retaining pre-existing marks.
    pub fn extend_range(&mut self, delta: isize, height: usize) {
        if self.range.is_none() {
            self.anchor_range();
        }
        self.shift_cursor(delta, height);
        if self.parent_focused() {
            self.reset_range();
        } else if let Some(path) = self.current().and_then(Entry::path_target) {
            self.select_range_target(path, height);
        }
    }

    /// Select a range to a native path in the current sorted and filtered listing.
    pub fn select_range_to(&mut self, path: PathBuf, height: usize) {
        self.select_range_target(NavigationTarget::Native(path), height);
    }

    pub(crate) fn select_range_target(&mut self, path: NavigationTarget, height: usize) {
        let Some(target) = self.visible_path_index(&path) else {
            return;
        };
        self.selection_revision = self.selection_revision.wrapping_add(1);
        if self.range.is_none() {
            self.anchor_range();
        }
        let mut range = self
            .range
            .take()
            .unwrap_or_else(|| self.range_at(target, path.clone()));
        let anchor = self.visible_path_index(&range.anchor);
        if anchor.is_none() {
            range = self.range_at(target, path);
        }
        let anchor = anchor.unwrap_or(target);
        self.update_range(&mut range, anchor.min(target)..=anchor.max(target));
        self.range = Some(range);
        self.scroll = self.viewport_start(height);
        self.set_entry_focus(Some(self.visible[target]));
        self.shift_cursor(0, height);
    }

    fn range_at(&self, index: usize, anchor: NavigationTarget) -> RangeSelection {
        RangeSelection {
            anchor,
            identity: self.entries[self.visible[index]].identity.clone(),
            added: HashSet::new(),
        }
    }

    fn update_range(
        &mut self,
        range: &mut RangeSelection,
        indices: std::ops::RangeInclusive<usize>,
    ) {
        let selected: HashSet<_> = indices
            .clone()
            .filter_map(|i| self.entries[self.visible[i]].path_target())
            .collect();
        for path in range.added.difference(&selected) {
            self.remove_mark(path);
        }
        range.added.retain(|path| selected.contains(path));
        for i in indices {
            if let Some((path, identity)) = self.entries[self.visible[i]].mark_target()
                && !self.has_mark(&path)
            {
                self.add_mark(path.clone(), identity);
                range.added.insert(path);
            }
        }
    }

    fn visible_path_index(&self, path: &NavigationTarget) -> Option<usize> {
        self.visible
            .iter()
            .position(|i| self.entries[*i].matches_target(path))
    }
}

fn matching_anchor(range: &RangeSelection, entry: &Entry) -> bool {
    if entry.error.is_some() || !entry.matches_target(&range.anchor) {
        return false;
    }
    match &range.anchor {
        NavigationTarget::Sftp(_) => true,
        NavigationTarget::Native(_) => range
            .identity
            .as_ref()
            .zip(entry.identity.as_ref())
            .is_some_and(|(old, fresh)| {
                old.object.is_some() && fresh.object.is_some() && same_object(old, fresh)
            }),
    }
}

impl Entry {
    pub(crate) fn path_target(&self) -> Option<NavigationTarget> {
        if let Some(remote) = &self.remote {
            Some(NavigationTarget::Sftp(remote.path.clone()))
        } else {
            self.path.clone().map(NavigationTarget::Native)
        }
    }

    pub(crate) fn matches_target(&self, target: &NavigationTarget) -> bool {
        match target {
            NavigationTarget::Native(path) => self.native_path() == Some(path),
            NavigationTarget::Sftp(path) => self.remote_path() == Some(path.as_bytes()),
        }
    }

    pub(super) fn mark_target(&self) -> Option<(NavigationTarget, Option<Identity>)> {
        let target = self.path_target()?;
        if matches!(target, NavigationTarget::Native(_)) && self.identity.is_none() {
            return None;
        }
        Some((target, self.identity.clone()))
    }
}
