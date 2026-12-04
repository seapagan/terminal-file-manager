//! Read-only evidence for one authenticated destination transport.
mod capacity;
mod exec;
mod protocol;

use std::time::Duration;

use tokio::sync::{oneshot, watch};

use super::Session;
pub(super) use capacity::Capacity;
#[cfg(test)]
pub(crate) use exec::Tools;
pub(crate) use exec::{Exec, Zoxide};
pub(crate) use protocol::Protocol;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub sftp: Option<Result<Protocol, ()>>,
    pub exec: Option<Exec>,
}

impl Session {
    pub(crate) async fn discover(
        &self,
        cancelled: oneshot::Receiver<()>,
        updates: watch::Sender<Capabilities>,
    ) {
        let mut cancelled = Some(cancelled);
        let Some(channel) = capacity::open_probe(self, &mut cancelled).await else {
            updates.send_replace(Capabilities {
                sftp: Some(Err(())),
                exec: Some(Exec::Unavailable),
            });
            return;
        };
        let sftp = protocol::probe(channel, &mut cancelled)
            .await
            .map_err(|_| ());
        updates.send_modify(|facts| facts.sftp = Some(sftp));
        if cancelled
            .as_mut()
            .is_some_and(|signal| signal.try_recv() != Err(oneshot::error::TryRecvError::Empty))
        {
            return;
        }
        let exec = match capacity::open_probe(self, &mut cancelled).await {
            Some(channel) => exec::probe(channel, &mut cancelled).await,
            None => Exec::Unavailable,
        };
        updates.send_modify(|facts| facts.exec = Some(exec));
    }
}
