//! Native extension classes never use rendered filenames as identity.
use super::Pane;
use crate::fs::{Entry, EntryKind};
use std::path::Path;

fn extension<'a>(entry: &'a Entry, compounds: &'a [String], final_only: bool) -> Option<&'a [u8]> {
    if entry.kind != EntryKind::File
        || entry.error.is_some()
        || (entry.identity.is_none() && entry.remote_path().is_none())
    {
        return None;
    }
    let name = super::pattern::name_bytes(entry);
    if !final_only
        && let Some(suffix) = compounds
            .iter()
            .filter(|s| name.len() > s.len() && name.ends_with(s.as_bytes()))
            .max_by_key(|s| s.len())
    {
        return Some(suffix.as_bytes());
    }
    final_extension(entry, name)
}

fn final_extension<'a>(entry: &'a Entry, name: &'a [u8]) -> Option<&'a [u8]> {
    if entry.remote_name().is_some() {
        let dot = name.iter().rposition(|byte| *byte == b'.')?;
        return (dot > 0 && dot + 1 < name.len()).then(|| &name[dot + 1..]);
    }
    Path::new(&entry.name)
        .extension()
        .filter(|e| !e.is_empty())
        .map(|e| e.as_encoded_bytes())
}

impl Pane {
    /// Replace all pane marks with visible files matching the highlighted extension.
    pub fn mark_extension(&mut self, compounds: &[String], final_only: bool) {
        if self.error.is_some() || self.pending.is_some() {
            return;
        }
        let Some(reference) = self
            .current()
            .and_then(|e| extension(e, compounds, final_only))
        else {
            return;
        };
        let selected: Vec<_> = self
            .visible
            .iter()
            .map(|i| &self.entries[*i])
            .filter(|entry| extension(entry, compounds, final_only) == Some(reference))
            .filter_map(Entry::mark_target)
            .collect();
        self.reset_range();
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.clear_marks();
        for (path, identity) in selected {
            self.add_mark(path, identity);
        }
    }
}
