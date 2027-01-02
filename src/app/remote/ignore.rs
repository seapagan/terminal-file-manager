use super::{App, EntryKind, HashSet, Pane, Request, RequestKind, SftpString};
use crate::{app::IgnoreMode, notifications::Severity};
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
        if state.entries.is_empty() && !remote.refresh_ignore {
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
        if matches!(remote.ignore_load, Load::Fetching(_)) || !state.warnings.is_empty() {
            remote.ignore_load = Load::Pending;
            state.warnings.clear();
        }
        true
    }

    pub(crate) fn complete_sftp_ignore(
        &mut self,
        request: &Request,
        result: Result<HashSet<SftpString>, String>,
    ) -> bool {
        let Some(pane) = self.finish_sftp_ignore(request) else {
            return false;
        };
        let warning = result
            .as_ref()
            .err()
            .map(|error| format!("Git ignore status unknown: {}", crate::ui::clean(error)));
        let notice_changed = pane.warnings.first() != warning.as_ref();
        if notice_changed {
            pane.warnings = warning.iter().cloned().collect();
        }
        let excluded = result.ok();
        let creation = pane.take_creation(true);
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
        let focused = if pane.error.is_some() {
            // Ignore discovery can update retained rows after a failed listing.
            pane.defer_creation(creation);
            false
        } else {
            pane.restore_creation(creation)
        };
        if let Some(warning) = warning.filter(|_| notice_changed) {
            self.notifications.notify(
                format!("Pane {}: {warning}", request.pane + 1),
                self.now,
                Severity::Warning,
            );
        }
        changed || notice_changed || focused
    }

    fn finish_sftp_ignore(&mut self, request: &Request) -> Option<&mut Pane> {
        let pane = self.panes.get_mut(request.pane)?;
        let RequestKind::SftpIgnore { path, entries, .. } = &request.kind else {
            return None;
        };
        if pane.ignore == IgnoreMode::Off || pane.remote_path() != Some(path.as_bytes()) {
            return None;
        }
        let remote = pane.remote.as_mut()?;
        if remote.link != super::Link::Online {
            return None;
        }
        let Load::Fetching(expected) = &remote.ignore_load else {
            return None;
        };
        // The fetch token is tied to these rows. A file activation can change the listing
        // generation without replacing them, while refresh or Off retires the token.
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
            Ok(HashSet::from([SftpString::from(raw.as_slice())]))
        ));
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Dim);
        assert_eq!(ctrl.app.panes[1].visible.len(), 2);
        cycle_ignore(&mut ctrl);
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Hide);
        assert_eq!(ctrl.app.panes[1].visible.len(), 1);
        let refresh = ctrl.app.request_refresh(1).unwrap();
        assert!(
            !ctrl
                .app
                .complete_sftp_ignore(&initial, Err("obsolete".into()))
        );
        assert!(ctrl.app.complete_sftp(&refresh, Ok(vec![row(raw)])));
        let latest = ctrl.app.request_sftp_ignore(1).unwrap();
        assert!(matches!(
            latest.kind,
            RequestKind::SftpIgnore { refresh: true, .. }
        ));
        assert!(ctrl.app.complete_sftp_ignore(
            &latest,
            Ok(HashSet::from([SftpString::from(raw.as_slice())]))
        ));
        assert!(ctrl.app.panes[1].visible.is_empty());
        cycle_ignore(&mut ctrl);
        assert_eq!(ctrl.app.panes[1].ignore, IgnoreMode::Off);
        assert_eq!(ctrl.app.panes[1].visible.len(), 1);
    }

    #[test]
    fn only_the_current_remote_ignore_failure_warns_without_hiding_unknown_entries() {
        let mut app = App::new("fixture".into());
        let repo = SftpString::from(b"/repo".as_slice());
        app.install_remote_rows(1, repo, vec![row(b"file")]);
        app.panes[1].ignore = IgnoreMode::Hide;
        let obsolete = app.request_sftp_ignore(1).unwrap();
        let refresh = app.request_refresh(1).unwrap();
        assert!(!app.complete_failure(&obsolete, "obsolete while refreshing".into()));
        assert!(app.complete_sftp(&refresh, Ok(vec![row(b"file")])));
        let latest = app.request_sftp_ignore(1).unwrap();

        assert!(!app.complete_failure(&obsolete, "obsolete".into()));
        assert!(app.notifications.history.is_empty());
        let inaccessible = "Permission denied reading .gitignore";
        assert!(app.complete_failure(&latest, inaccessible.into()));
        assert_eq!(app.panes[1].entries[0].ignored, None);
        assert_eq!(app.panes[1].visible.len(), 1);
        assert!(app.request_sftp_ignore(1).is_none());
        let notice = &app.notifications.history[0];
        assert_eq!(notice.severity, crate::notifications::Severity::Warning);
        assert!(notice.text.contains(inaccessible), "{}", notice.text);
        assert!(!app.complete_failure(&latest, inaccessible.into()));

        let refresh = app.request_refresh(1).unwrap();
        assert!(app.complete_sftp(&refresh, Ok(vec![row(b"file")])));
        let repeated = app.request_sftp_ignore(1).unwrap();
        assert!(!app.complete_failure(&repeated, inaccessible.into()));
        assert_eq!(app.notifications.history.len(), 1);
        assert_eq!(app.notifications.history[0].occurrences, 1);
    }

    #[test]
    fn non_navigating_activation_preserves_completed_and_inflight_classification() {
        for complete_first in [true, false] {
            let mut app = App::new("fixture".into());
            app.install_remote_rows(1, b"/repo".as_slice().into(), vec![row(b"file")]);
            let ignore = app.request_sftp_ignore(1).unwrap();
            let excluded = Ok(HashSet::from([SftpString::from(b"file".as_slice())]));
            if complete_first {
                assert!(app.complete_sftp_ignore(&ignore, excluded.clone()));
            }
            let activation = app
                .request_remote_activation(1, b"/repo/file".as_slice().into(), EntryKind::File)
                .unwrap();
            assert!(app.complete_sftp_file(&activation));
            if !complete_first {
                assert!(app.complete_sftp_ignore(&ignore, excluded));
            }
            assert_eq!(app.panes[1].entries[0].ignored, Some(true));
            assert!(app.request_sftp_ignore(1).is_none(), "{complete_first}");
        }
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

        let excluded = Ok(HashSet::from([SftpString::from(b"file".as_slice())]));
        assert!(!app.complete_sftp_ignore(&resumed, excluded.clone()));
        assert!(app.complete_sftp_ignore(&replacement, excluded));
        assert!(app.panes[0].visible.is_empty());
        assert!(app.request_sftp_ignore(0).is_none());
    }

    #[test]
    fn empty_remote_listings_skip_discovery_except_for_explicit_invalidation() {
        let mut app = App::new("fixture".into());
        app.install_remote_rows(0, b"/repo".as_slice().into(), Vec::new());
        assert!(app.request_sftp_ignore(0).is_none());

        let refresh = app.request_refresh(0).unwrap();
        assert!(app.complete_sftp(&refresh, Ok(Vec::new())));
        let invalidate = app.request_sftp_ignore(0).unwrap();
        assert!(matches!(
            &invalidate.kind,
            RequestKind::SftpIgnore { refresh: true, entries, .. } if entries.is_empty()
        ));
        assert!(!app.complete_sftp_ignore(&invalidate, Ok(HashSet::new())));
        assert!(app.request_sftp_ignore(0).is_none());
    }

    #[test]
    fn disabling_ignore_clears_the_warning_and_resumes_discovery_when_reenabled() {
        let mut app = App::new("fixture".into());
        app.install_remote_rows(0, b"/repo".as_slice().into(), vec![row(b"file")]);
        let ignore = app.request_sftp_ignore(0).unwrap();
        assert!(app.complete_failure(&ignore, "Cannot read .gitignore".into()));
        assert_eq!(app.panes[0].warnings.len(), 1);

        assert!(app.select_policy(crate::input::Action::Ignore, 2));
        assert!(app.suspend_sftp_ignore(0));
        assert!(app.panes[0].warnings.is_empty());
        assert_eq!(app.notifications.history.len(), 1);

        assert!(app.select_policy(crate::input::Action::Ignore, 0));
        let replacement = app.request_sftp_ignore(0).unwrap();
        assert!(
            app.complete_sftp_ignore(&replacement, Ok(HashSet::from([b"file".as_slice().into()])))
        );
        assert_eq!(app.panes[0].entries[0].ignored, Some(true));
    }

    fn cycle_ignore(ctrl: &mut Controller) {
        let geometry = crate::ui::geometry(&ctrl.app, Rect::new(0, 0, 100, 24));
        let press = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
        ctrl.handle(Event::Key(press), &geometry, Default::default());
    }
}
