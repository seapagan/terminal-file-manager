use super::{App, EntryKind, HashSet, Request, RequestKind, SftpString};

impl App {
    pub(crate) fn request_sftp_ignore(&mut self, pane: usize) -> Option<Request> {
        let state = self.panes.get_mut(pane)?;
        let remote = state.remote.as_mut()?;
        let entries = state
            .entries
            .iter()
            .filter_map(|entry| {
                Some((
                    entry.remote.as_ref()?.name.clone(),
                    entry.kind == EntryKind::Directory,
                ))
            })
            .collect();
        Some(Request {
            pane,
            generation: state.generation,
            path: None,
            kind: RequestKind::SftpIgnore {
                path: remote.path.clone(),
                entries,
                refresh: std::mem::take(&mut remote.refresh_ignore),
            },
        })
    }

    pub(crate) fn complete_sftp_ignore(
        &mut self,
        request: &Request,
        excluded: Option<HashSet<SftpString>>,
    ) -> bool {
        let Some(pane) = self.panes.get_mut(request.pane) else {
            return false;
        };
        let RequestKind::SftpIgnore { path, .. } = &request.kind else {
            return false;
        };
        if pane.generation != request.generation || pane.remote_path() != Some(path.as_bytes()) {
            return false;
        }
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
        if changed && pane.ignore == super::super::IgnoreMode::Hide {
            pane.refilter_at(row);
        }
        changed && pane.ignore != super::super::IgnoreMode::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::IgnoreMode,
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

    fn cycle_ignore(ctrl: &mut Controller) {
        let geometry = crate::ui::geometry(&ctrl.app, Rect::new(0, 0, 100, 24));
        let press = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE);
        ctrl.handle(Event::Key(press), &geometry, Default::default());
    }
}
