use super::{Dialog, Field, Intent, Layout};
use ratatui::layout::{Position, Rect};

impl Layout {
    pub(crate) fn help(&self) -> Option<Rect> {
        self.shell.help
    }

    pub(crate) fn buttons(&self) -> impl Iterator<Item = usize> + '_ {
        self.shell
            .actions
            .iter()
            .filter(|region| region.action.enabled)
            .map(|region| region.index)
    }

    pub(crate) fn action(&self, index: usize) -> Option<Intent> {
        self.shell
            .actions
            .iter()
            .find(|region| region.index == index && region.action.enabled)
            .map(|region| region.action.intent)
    }

    pub(crate) fn challenge_page(&self, forward: bool) -> usize {
        let step = usize::from(self.shell.body.height.saturating_sub(1).max(1));
        if forward {
            self.scroll.saturating_add(step).min(self.scroll_limit)
        } else {
            self.scroll.saturating_sub(step)
        }
    }

    pub(crate) fn click(&self, dialog: &mut Dialog, column: u16, row: u16) -> Option<Intent> {
        let point = Position::new(column, row);
        if self.shell.close.is_some_and(|area| area.contains(point)) {
            return Some(Intent::Cancel);
        }
        if self.shell.body.contains(point)
            && let Some(field) = self
                .rows
                .get(usize::from(row - self.shell.body.y))
                .and_then(|row| row.field)
        {
            if let Field::Result(index) = field {
                return Some(Intent::Pick(index));
            }
            if dialog.focus == field && field == Field::Method {
                dialog.change_method(1);
            }
            dialog.focus = field;
        }
        self.shell.hit(column, row).copied()
    }
}
