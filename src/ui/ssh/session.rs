mod capabilities;

use super::{Action, Dialog, Field, Intent, KeyCode, Role, Row, prose, row};
use crate::app::Link;

pub(super) fn actions(
    dialog: &Dialog,
    cancel: Action<Intent>,
) -> (&'static str, Vec<Action<Intent>>, Option<usize>) {
    let mut actions = vec![
        Action::custom("Connect to another host", Intent::Another, KeyCode::Enter),
        Action::custom("Disconnect", Intent::Disconnect, KeyCode::Enter),
        cancel,
    ];
    let recovery = match dialog.link {
        Some(Link::Disconnected) => Some(("Reconnect", true)),
        Some(Link::Reconnecting) => Some(("Cancel reconnect", false)),
        _ => None,
    };
    if let Some((label, start)) = recovery {
        actions.push(Action::custom(
            label,
            Intent::Recovery(start),
            KeyCode::Enter,
        ));
    }
    ("SSH connection", actions, Some(dialog.choice))
}

pub(super) fn rows(dialog: &Dialog, width: u16) -> Vec<Row<Field>> {
    if dialog.reconnect {
        return reconnect_rows(dialog, width);
    }
    let mut rows = prose("Connection", Role::SectionHeader, width);
    if let Some(link) = dialog.link.filter(|link| link.unavailable().is_some()) {
        let endpoint = dialog
            .connected
            .as_ref()
            .map_or_else(String::new, ToString::to_string);
        rows.extend(prose(
            &format!("{} {endpoint}", link.suffix().trim()),
            Role::Warning,
            width,
        ));
        return rows;
    }
    rows.extend(match &dialog.connected {
        Some(endpoint) => prose(&format!("Connected to {endpoint}"), Role::Value, width),
        None => prose("Connected over SSH", Role::Value, width),
    });
    rows.extend(capabilities::rows(&dialog.capabilities, width));
    rows
}

fn reconnect_rows(dialog: &Dialog, width: u16) -> Vec<Row<Field>> {
    let mut rows = prose(&dialog.endpoint, Role::Key, width);
    rows.extend(
        dialog
            .fields()
            .iter()
            .flat_map(|&field| row(dialog, field, width).wrap(width)),
    );
    if let Some(error) = dialog.error {
        rows.extend(prose(error, Role::Warning, width));
    }
    rows
}
