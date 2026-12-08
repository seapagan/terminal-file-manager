use std::{sync::Arc, time::Duration};

use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};

use crate::ui::ssh::Intent;

enum Input {
    Pointer,
    Enter,
    ResetEnter,
    Other,
}

#[derive(Default)]
pub(in crate::input) struct StageInput {
    pointer: Option<Gesture>,
    enter: Option<Gesture>,
}

struct Gesture {
    stage: Arc<()>,
    at: Duration,
}

impl StageInput {
    pub(super) fn accepts(
        &mut self,
        event: &Event,
        intent: Option<Intent>,
        stage: &Arc<()>,
        now: Duration,
    ) -> bool {
        let (previous, window) = match input(event) {
            Input::Pointer => (&mut self.pointer, Some(super::super::click::DOUBLE_CLICK)),
            Input::Enter => (&mut self.enter, None),
            Input::ResetEnter => {
                self.enter = None;
                return true;
            }
            Input::Other => return true,
        };
        // Legacy terminals can report held Enter as repeated presses. Keep the
        // original stage throughout a burst, even across multiple queued presses.
        if matches!(
            intent,
            Some(Intent::Trust(_) | Intent::Answer | Intent::SaveHost)
        ) && let Some(prior) = previous
            && !Arc::ptr_eq(&prior.stage, stage)
            && window.is_none_or(|window| now.saturating_sub(prior.at) <= window)
        {
            prior.at = now;
            return false;
        }
        *previous = Some(Gesture {
            stage: stage.clone(),
            at: now,
        });
        true
    }
}

fn input(event: &Event) -> Input {
    match event {
        Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
            Input::Pointer
        }
        Event::Key(key) if key.code == KeyCode::Enter => match key.kind {
            KeyEventKind::Press => Input::Enter,
            KeyEventKind::Release => Input::ResetEnter,
            KeyEventKind::Repeat => Input::Other,
        },
        Event::Key(key) if key.kind == KeyEventKind::Press => Input::ResetEnter,
        Event::Paste(_) => Input::ResetEnter,
        _ => Input::Other,
    }
}
