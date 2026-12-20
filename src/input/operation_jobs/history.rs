use super::{Controller, Intent, KeyCode};

pub(super) fn key(controller: &mut Controller, key: KeyCode) {
    let state = &mut controller.app.operations;
    if navigate_history(state, key) {
        return;
    }
    match key {
        KeyCode::Esc | KeyCode::F(9) => state.show_history = false,
        KeyCode::Enter if state.suspended_dialog.is_none() => open_conflict(state),
        KeyCode::Char(key) => request_history_action(state, key),
        _ => {}
    }
}

fn navigate_history(state: &mut crate::operations::State, key: KeyCode) -> bool {
    match key {
        KeyCode::Up | KeyCode::Char('k') => {
            state.cursor = state.cursor.saturating_sub(1);
            state.scroll = 0;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.cursor = (state.cursor + 1).min(state.history.len().saturating_sub(1));
            state.scroll = 0;
        }
        KeyCode::Char('e' | 'E') => {
            state.jobs_evidence = !state.jobs_evidence;
            state.scroll = 0;
        }
        KeyCode::PageUp => state.scroll = state.scroll.saturating_sub(8),
        KeyCode::PageDown => state.scroll = state.scroll.saturating_add(8),
        _ => return false,
    }
    true
}

fn request_history_action(state: &mut crate::operations::State, key: char) {
    let Some(job) = state.history.get(state.cursor) else {
        return;
    };
    let intent = match key.to_ascii_lowercase() {
        'r' => {
            (state.suspended_dialog.is_none() && state.waiting_exit.is_none() && job.can_retry())
                .then_some(Intent::Retry(job.id))
        }
        'c' => job.active().then_some(Intent::Cancel(job.id)),
        'x' => (state.waiting_exit.is_none() && job.can_reconcile())
            .then_some(Intent::Reconcile(job.id)),
        _ => None,
    };
    state.outbox.extend(intent);
}

fn open_conflict(state: &mut crate::operations::State) {
    if let Some(job) = state.history.get(state.cursor)
        && let Some(index) = state
            .conflicts
            .iter()
            .position(|conflict| conflict.id == job.id)
        && let Some(conflict) = state.conflicts.remove(index)
    {
        state.conflicts.push_front(conflict);
    }
    state.show_history = false;
    state.scroll = 0;
}
