//! Read-only evidence for one authenticated destination transport.
mod capacity;
mod exec;
mod protocol;

use std::time::Duration;

use tokio::sync::{oneshot, watch};

use super::Session;
pub(crate) use capacity::Evidence;
pub(super) use capacity::{Capacity, Slot, Work};
#[cfg(test)]
pub(crate) use exec::Tools;
pub(crate) use exec::{Exec, Zoxide};
pub(crate) use protocol::Protocol;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub capacity: Evidence,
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
        let Ok(capacity) = self.channel_capacity(&mut cancelled).await else {
            return;
        };
        updates.send_modify(|facts| facts.capacity = capacity);
        let Some((channel, slot)) = self.open_probe(&mut cancelled).await else {
            updates.send_modify(|facts| {
                facts.sftp = Some(Err(()));
                facts.exec = Some(Exec::Unavailable);
            });
            return;
        };
        let sftp = protocol::probe(channel, &mut cancelled).await;
        if sftp
            .as_ref()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::Unsupported)
        {
            slot.retain_uncertain_slot();
        }
        drop(slot);
        updates.send_modify(|facts| facts.sftp = Some(sftp.map_err(|_| ())));
        let exec = match self.open_probe(&mut cancelled).await {
            Some((channel, slot)) => {
                let (exec, closed) = exec::probe(channel, &mut cancelled).await;
                if !closed {
                    slot.retain_uncertain_slot();
                }
                exec
            }
            None => Exec::Unavailable,
        };
        updates.send_modify(|facts| facts.exec = Some(exec));
    }

    pub(super) async fn channel_capacity(
        &self,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> std::io::Result<Evidence> {
        self.capacity
            .evidence
            .get_or_try_init(|| async {
                let evidence = capacity::measure(self, cancelled).await;
                if was_cancelled(cancelled) {
                    return Err(super::sftp::interrupted());
                }
                self.capacity.measured(evidence);
                Ok(evidence)
            })
            .await
            .copied()
    }

    async fn open_probe(
        &self,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> Option<(super::channels::SessionChannel, std::sync::Arc<Slot>)> {
        use super::{channels::Priority, sftp::cancellation, timeout};
        if !self.capacity.can_probe() || was_cancelled(cancelled) {
            return None;
        }
        let open = async {
            let slot = self.capacity.acquire(Work::Probe).await;
            let (channel, slot) = self
                .opens
                .open(&self.handle, Priority::Discovery, Some(slot))
                .await
                .ok()?;
            Some((channel, slot.expect("probe holds its slot")))
        };
        tokio::select! {
            biased;
            () = cancellation(cancelled) => None,
            result = timeout(PROBE_TIMEOUT, open) => result.ok().flatten(),
        }
    }
}

fn was_cancelled(signal: &mut Option<oneshot::Receiver<()>>) -> bool {
    signal
        .as_mut()
        .is_some_and(|signal| signal.try_recv() != Err(oneshot::error::TryRecvError::Empty))
}
