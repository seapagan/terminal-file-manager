use super::{NavigationTarget, Pane};
use crate::operations::OperationPath;

/// One pending cursor intent; later user activity takes precedence.
pub(super) struct CreationFocus {
    id: u64,
    path: NavigationTarget,
    cursor: Option<NavigationTarget>,
    revision: u64,
    completed_generation: Option<u64>,
}

impl CreationFocus {
    pub(super) fn current(&self, pane: &Pane) -> bool {
        self.revision == pane.selection_revision && self.cursor == pane.creation_cursor()
    }
}

impl Pane {
    pub(super) fn take_creation(&mut self, continuous: bool) -> Option<CreationFocus> {
        self.creation
            .take()
            .filter(|intent| continuous && intent.current(self))
    }

    fn creation_cursor(&self) -> Option<NavigationTarget> {
        if let Some(remote) = &self.remote {
            remote.cursor.clone().map(NavigationTarget::Sftp)
        } else {
            self.cursor.clone().map(NavigationTarget::Native)
        }
    }

    pub(crate) fn track_creation(&mut self, id: u64, path: OperationPath) {
        let path = match path {
            OperationPath::Local(path)
                if self.pending.is_none() && path.parent() == self.path.as_deref() =>
            {
                NavigationTarget::Native(path)
            }
            OperationPath::Sftp(path) if path.is_child_of(self) => {
                NavigationTarget::Sftp(path.as_bytes().into())
            }
            _ => return,
        };
        self.creation = Some(CreationFocus {
            id,
            path,
            cursor: self.creation_cursor(),
            revision: self.selection_revision,
            completed_generation: None,
        });
    }

    pub(crate) fn finish_creation(&mut self, id: u64, success: bool) {
        if self.creation.as_ref().is_some_and(|intent| intent.id == id) {
            self.creation = self
                .creation
                .take()
                .filter(|intent| success && intent.current(self));
            if let Some(intent) = &mut self.creation {
                intent.completed_generation = Some(self.generation);
            }
        }
    }

    pub(super) fn defer_creation(&mut self, intent: Option<CreationFocus>) {
        if let Some(mut intent) = intent {
            intent.revision = self.selection_revision;
            intent.cursor = self.creation_cursor();
            self.creation = Some(intent);
        }
    }

    pub(super) fn restore_creation(&mut self, intent: Option<CreationFocus>) -> bool {
        let Some(intent) = intent else { return false };
        if intent
            .completed_generation
            .is_none_or(|generation| self.generation <= generation)
        {
            self.defer_creation(Some(intent));
            return false;
        }
        let Some(index) = self
            .visible
            .iter()
            .copied()
            .find(|&i| self.entries[i].matches_target(&intent.path))
        else {
            return false;
        };
        self.set_entry_focus(Some(index));
        self.reset_range();
        true
    }
}
