use super::{App, EntryKind, HashSet, Pane, Request, RequestKind, SftpString};
use crate::app::IgnoreMode;
use std::sync::Arc;

pub(super) enum Load {
    Pending,
    Fetching(Arc<[(SftpString, bool)]>),
    Complete,
}

impl App {
    pub(crate) fn request_sftp_ignore(&mut self, pane: usize) -> Option<Request> {
        let state = self.panes.get_mut(pane)?;
        if state.listing || state.ignore == IgnoreMode::Off {
            return None;
        }
        let remote = state.remote.as_mut()?;
        if remote.link != super::Link::Online || !matches!(remote.ignore_load, Load::Pending) {
            return None;
        }
        let entries: Arc<[_]> = state
            .entries
            .iter()
            .filter_map(|entry| {
                Some((
                    entry.remote.as_ref()?.name.clone(),
                    entry.kind == EntryKind::Directory,
                ))
            })
            .collect();
        remote.ignore_load = Load::Fetching(entries.clone());
        Some(Request {
            pane,
            generation: state.generation,
            path: None,
            kind: RequestKind::SftpIgnore {
                path: remote.path.clone(),
                entries,
                refresh: remote.refresh_ignore,
            },
        })
    }

    pub(crate) fn suspend_sftp_ignore(&mut self, pane: usize) -> bool {
        let Some(state) = self
            .panes
            .get_mut(pane)
            .filter(|state| state.ignore == IgnoreMode::Off)
        else {
            return false;
        };
        let Some(remote) = state.remote.as_mut() else {
            return false;
        };
        if matches!(remote.ignore_load, Load::Fetching(_)) {
            remote.ignore_load = Load::Pending;
        }
        true
    }

    pub(crate) fn complete_sftp_ignore(
        &mut self,
        request: &Request,
        excluded: Option<HashSet<SftpString>>,
    ) -> bool {
        let Some(pane) = self.finish_sftp_ignore(request) else {
            return false;
        };
        let row = pane.cursor_index().unwrap_or(0);
        let mut changed = false;
        for entry in &mut pane.entries {
            let next = entry
                .remote
                .as_ref()
                .zip(excluded.as_ref())
                .map(|(entry, excluded)| excluded.contains(&entry.name));
            changed |= (entry.ignored == Some(true)) != (next == Some(true));
            entry.ignored = next;
        }
        if changed && pane.ignore == IgnoreMode::Hide {
            pane.refilter_at(row);
        }
        changed && pane.ignore != IgnoreMode::Off
    }

    fn finish_sftp_ignore(&mut self, request: &Request) -> Option<&mut Pane> {
        let pane = self.panes.get_mut(request.pane)?;
        let RequestKind::SftpIgnore { path, entries, .. } = &request.kind else {
            return None;
        };
        if pane.generation != request.generation || pane.remote_path() != Some(path.as_bytes()) {
            return None;
        }
        let remote = pane.remote.as_mut()?;
        let Load::Fetching(expected) = &remote.ignore_load else {
            return None;
        };
        // Toggling Off and back on can issue another lookup in the same listing generation.
        if !Arc::ptr_eq(entries, expected) {
            return None;
        }
        remote.ignore_load = Load::Complete;
        remote.refresh_ignore = false;
        Some(pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fs::Entry,
        input::{Bindings, Controller},
    };
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::layout::Rect;

    fn row(name: &[u8]) -> Entry {
        Entry::from_sftp_metadata(
            [b"/repo/".as_slice(), name].concat().into(),
            name.into(),
            Default::default(),
            0,
        )
    }

    #[test]
    fn policy_uses_raw_classification_and_discards_results_from_before_a_refresh() {
        let raw = b"file-\xff";
        let mut app = App::new("fixture".into());
        app.install_remote_rows(
            1,
            b"/repo".as_slice().into(),
            vec![row(raw), row(b"file-\xef\xbf\xbd")],
        );
        app.active = 1;
        let mut ctrl = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Default::default(),
        );
        let initial = ctrl.app.request_sftp_ignore(1).unwrap();
        assert!(ctrl.app.complete_sftp_ignore(
            &initial,
            Some(HashSet::from([SftpString::from(raw.as_slice())]))
        ));
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Dim);
        assert_eq!(ctrl.app.panes[1].visible.len(), 2);
        cycle_ignore(&mut ctrl);
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Hide);
        assert_eq!(ctrl.app.panes[1].visible.len(), 1);
        let refresh = ctrl.app.request_refresh(1).unwrap();
        assert!(!ctrl.app.complete_sftp_ignore(&initial, None));
        assert!(ctrl.app.complete_sftp(&refresh, Ok(vec![row(raw)])));
        let latest = ctrl.app.request_sftp_ignore(1).unwrap();
        assert!(matches!(
            latest.kind,
            RequestKind::SftpIgnore { refresh: true, .. }
        ));
        assert!(ctrl.app.complete_sftp_ignore(
            &latest,
            Some(HashSet::from([SftpString::from(raw.as_slice())]))
        ));
        assert!(ctrl.app.panes[1].visible.is_empty());
        cycle_ignore(&mut ctrl);
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Off);
        assert_eq!(ctrl.app.panes[1].visible.len(), 1);
    }

    #[test]
    fn disabled_ignore_skips_remote_reads_and_retains_queued_refresh() {
        let mut app = App::new("fixture".into());
        app.panes[0].ignore = IgnoreMode::Off;
        app.install_remote_rows(0, b"/repo".as_slice().into(), vec![row(b"file")]);
        assert!(app.request_sftp_ignore(0).is_none());

        let refresh = app.request_refresh(0).unwrap();
        assert!(app.complete_sftp(&refresh, Ok(vec![row(b"file")])));
        assert!(app.request_sftp_ignore(0).is_none());

        assert!(app.select_policy(crate::input::Action::Ignore, 1));
        let resumed = app.request_sftp_ignore(0).unwrap();
        assert!(matches!(
            resumed.kind,
            RequestKind::SftpIgnore { refresh: true, .. }
        ));
        assert!(app.request_sftp_ignore(0).is_none());
        assert!(app.select_policy(crate::input::Action::Ignore, 2));
        assert!(app.suspend_sftp_ignore(0));
        assert!(app.request_sftp_ignore(0).is_none());
        assert!(app.select_policy(crate::input::Action::Ignore, 1));
        let replacement = app.request_sftp_ignore(0).unwrap();
        assert!(matches!(
            replacement.kind,
            RequestKind::SftpIgnore { refresh: true, .. }
        ));

        let excluded = Some(HashSet::from([SftpString::from(b"file".as_slice())]));
        assert!(!app.complete_sftp_ignore(&resumed, excluded.clone()));
        assert!(app.complete_sftp_ignore(&replacement, excluded));
        assert!(app.panes[0].visible.is_empty());
        assert!(app.request_sftp_ignore(0).is_none());
    }

    fn cycle_ignore(ctrl: &mut Controller) {
        let geometry = crate::ui::geometry(&ctrl.app, Rect::new(0, 0, 100, 24));
        let press = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
        ctrl.handle(Event::Key(press), &geometry, Default::default());
    }
}
