use super::{Controller, Decision, Event, JobEvent};
use crate::operations::{State, destination_name_error};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

pub(super) fn active(state: &State) -> bool {
    !state.show_history
        && state
            .conflicts
            .front()
            .is_some_and(|pending| matches!(pending.event, JobEvent::DestinationName { .. }))
}

pub(super) fn handle(controller: &mut Controller, event: &Event) {
    let state = &mut controller.app.operations;
    if matches!(
        event,
        Event::Key(KeyEvent {
            code: KeyCode::F(9),
            kind: KeyEventKind::Press,
            ..
        })
    ) {
        state.show_history = true;
        state.jobs_evidence = false;
        state.scroll = 0;
        return;
    }
    let pending = state
        .conflicts
        .front_mut()
        .expect("active destination name review");
    let JobEvent::DestinationName {
        text,
        editor,
        win32_remote,
        ..
    } = &mut pending.event
    else {
        return;
    };
    let decision = match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => {
            key_decision(text, editor, *key, *win32_remote)
        }
        Event::Paste(value) if !value.chars().any(char::is_control) => {
            editor.insert(text, value, 4096);
            None
        }
        _ => None,
    };
    if let Some(decision) = decision {
        let _ = pending.reply.try_send(decision);
        state.conflicts.pop_front();
        state.scroll = 0;
    }
}

fn key_decision(
    text: &mut String,
    editor: &mut crate::editor::Editor,
    key: KeyEvent,
    win32_remote: bool,
) -> Option<Decision> {
    match (key.kind, key.code) {
        (KeyEventKind::Press, KeyCode::Enter)
            if destination_name_error(text, win32_remote).is_none() =>
        {
            Some(Decision::RenameDestination(text.clone()))
        }
        (KeyEventKind::Press, KeyCode::F(2)) => Some(Decision::Skip),
        (KeyEventKind::Press, KeyCode::Esc) => Some(Decision::Cancel),
        _ => {
            editor.key(text, key, 4096);
            None
        }
    }
}
