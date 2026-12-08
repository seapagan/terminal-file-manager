use super::Action;
use crate::app::App;

pub(super) fn blocked(app: &App, action: Action) -> Option<&'static str> {
    use Action::*;
    let remote = app.panes[app.active].is_remote();
    let opposite = app.panes[1 - app.active].is_remote();
    match action {
        Copy | CopyQuick | Move | MoveQuick if remote || opposite => {
            Some("Transfers involving an SSH pane are unavailable")
        }
        SaveQuit if remote || opposite => Some("An SSH pane cannot be saved as a session"),
        _ if remote => ssh_only(app, action),
        _ => None,
    }
}

fn ssh_only(app: &App, action: Action) -> Option<&'static str> {
    use Action::*;
    match action {
        Enter | Parent | Back | Forward | Refresh => app.panes[app.active]
            .ssh_link()
            .and_then(crate::app::Link::unavailable),
        Count => Some("Recursive totals are unavailable over SSH"),
        Mkdir | CreateFile | Trash | Delete | Rename | Attributes => {
            Some("SSH panes are read-only")
        }
        _ => None,
    }
}
