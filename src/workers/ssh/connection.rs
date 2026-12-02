use std::{io, ops::Deref, sync::Arc};

use tokio::sync::mpsc;

use crate::ssh::Session;

use super::reuse::Reuse;

pub(crate) struct Connection {
    session: Option<Ownership>,
    pub(super) reuse: Option<Reuse>,
}

enum Ownership {
    Managed(Box<Session>, Retire),
    Borrowed(Arc<Session>),
}

pub(in crate::workers) type Retire = mpsc::UnboundedSender<Session>;
pub(in crate::workers) type Retirements = mpsc::UnboundedReceiver<Session>;

impl Connection {
    pub(super) fn owned(session: Session, retirement: Retire, reuse: Option<Reuse>) -> Arc<Self> {
        Arc::new(Self {
            session: Some(Ownership::Managed(Box::new(session), retirement)),
            reuse,
        })
    }

    pub(in crate::workers) fn borrowed(session: Arc<Session>) -> Arc<Self> {
        Arc::new(Self {
            session: Some(Ownership::Borrowed(session)),
            reuse: None,
        })
    }
}

impl Deref for Connection {
    type Target = Session;

    fn deref(&self) -> &Session {
        match self.session.as_ref().expect("live SSH connection") {
            Ownership::Managed(session, _) => session,
            Ownership::Borrowed(session) => session,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(Ownership::Managed(session, retire)) = self.session.take() {
            // All panes and their in-flight requests share this owner.
            let _ = retire.send(*session);
        }
    }
}

pub(super) async fn retire(session: Session) -> io::Result<()> {
    if session.is_closed() {
        return Ok(());
    }
    session.disconnect().await
}
