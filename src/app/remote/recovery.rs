use super::{App, Pane, Request};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Link {
    Online,
    Reconnecting,
    Disconnected,
    Stale,
}

impl Link {
    pub(crate) fn suffix(self) -> &'static str {
        match self {
            Self::Online => "",
            Self::Reconnecting => " [reconnecting]",
            Self::Disconnected => " [disconnected]",
            Self::Stale => " [stale]",
        }
    }

    pub(crate) fn unavailable(self) -> Option<&'static str> {
        match self {
            Self::Reconnecting => Some("SSH is reconnecting. Use Alt+s to manage the connection."),
            Self::Disconnected => Some("SSH is disconnected. Use Alt+s to reconnect."),
            _ => None,
        }
    }
}

impl Pane {
    pub(crate) fn ssh_link(&self) -> Option<Link> {
        Some(self.remote.as_ref()?.link)
    }
}

impl App {
    pub(crate) fn ssh_unavailable(&mut self, pane: usize, link: Link) {
        let state = &mut self.panes[pane];
        let Some(remote) = state.remote.as_mut() else {
            return;
        };
        remote.link = link;
        remote.pending = None;
        state.creation = None;
        state.generation += 1;
        state.context += 1;
        state.listing = false;
        state.refresh_pending = false;
        let detail = &mut self.details[pane];
        detail.generation += 1;
        detail.canonical_pending = false;
    }

    pub(crate) fn refresh_recovered_ssh(&mut self, pane: usize) -> Option<Request> {
        let remote = self.panes[pane].remote.as_mut()?;
        remote.link = Link::Stale;
        remote.refresh_ignore = false;
        let path = remote.path.clone();
        self.request_remote_entry(pane, path)
    }
}
