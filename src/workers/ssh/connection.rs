use std::{
    io,
    ops::Deref,
    sync::{Arc, Mutex, OnceLock},
};

use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
};

use crate::ssh::{Session, capabilities::Capabilities};

use super::reuse::Reuse;

pub(crate) struct Connection {
    session: Option<Ownership>,
    pub(super) reuse: Option<Reuse>,
    discovery: OnceLock<Discovery>,
}

struct Discovery {
    result: watch::Receiver<Capabilities>,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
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
            discovery: OnceLock::new(),
        })
    }

    pub(in crate::workers) fn borrowed(session: Arc<Session>) -> Arc<Self> {
        Arc::new(Self {
            session: Some(Ownership::Borrowed(session)),
            reuse: None,
            discovery: OnceLock::new(),
        })
    }

    pub(crate) fn endpoint(&self) -> Option<crate::ssh::endpoint::Endpoint> {
        self.reuse
            .as_ref()
            .map(|reuse| reuse.route.destination.endpoint.clone())
            .or_else(|| self.direct_endpoint())
    }

    pub(super) fn discover(self: &Arc<Self>, runtime: &Handle) {
        self.discovery.get_or_init(|| {
            let (cancel, cancelled) = oneshot::channel();
            let (updates, result) = watch::channel(Capabilities::default());
            let connection = self.clone();
            runtime.spawn(async move { connection.deref().discover(cancelled, updates).await });
            Discovery {
                result,
                cancel: Mutex::new(Some(cancel)),
            }
        });
    }

    pub(super) fn capabilities(&self) -> Capabilities {
        let mut facts = self
            .discovery
            .get()
            .map_or_else(Capabilities::default, |discovery| {
                discovery.result.borrow().clone()
            });
        facts.usable_slots = self.usable_session_slots();
        facts
    }

    pub(super) fn cancel_discovery(&self) {
        if let Some(discovery) = self.discovery.get() {
            discovery
                .cancel
                .lock()
                .expect("SSH discovery cancellation")
                .take();
        }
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
    session.disconnect().await
}
