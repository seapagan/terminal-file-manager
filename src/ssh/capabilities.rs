//! Read-only evidence for one authenticated destination transport.
mod capacity;
mod exec;
mod protocol;
pub(crate) mod trash;

use std::time::Duration;

use tokio::sync::{oneshot, watch};

use super::Session;
pub(crate) use capacity::Evidence;
pub(crate) use capacity::TransferGuard;
pub(super) use capacity::{AbandonedOpen, Capacity, Slot, Work};
#[cfg(test)]
pub(crate) use exec::Tools;
pub(crate) use exec::{Exec, Zoxide};
pub(crate) use protocol::Protocol;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub capacity: Evidence,
    pub usable_slots: usize,
    pub sftp: Check<Protocol>,
    pub exec: Check<Exec>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Check<T> {
    #[default]
    Pending,
    Skipped,
    Unavailable,
    Complete(T),
}

impl Session {
    pub(crate) fn prioritize_transfer(&self) -> TransferGuard {
        self.capacity.prioritize_transfer()
    }

    pub(crate) fn usable_session_slots(&self) -> usize {
        self.capacity.usable()
    }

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
        let (channel, slot) = match self.open_probe(&mut cancelled).await {
            Ok(open) => open,
            Err(failure) => {
                updates.send_modify(|facts| {
                    facts.sftp = failure.check();
                    facts.exec = failure.check();
                });
                return;
            }
        };
        let sftp = protocol::probe(channel, &mut cancelled).await;
        if sftp
            .as_ref()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::Unsupported)
        {
            slot.retain_uncertain_slot();
        }
        drop(slot);
        updates.send_modify(|facts| {
            facts.sftp = sftp.map_or(Check::Unavailable, Check::Complete);
        });
        let exec = match self.open_probe(&mut cancelled).await {
            Ok((channel, slot)) => {
                let (exec, closed) = exec::probe(channel, &mut cancelled).await;
                if !closed {
                    slot.retain_uncertain_slot();
                }
                Check::Complete(exec)
            }
            Err(failure) => failure.check(),
        };
        updates.send_modify(|facts| facts.exec = exec);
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
    ) -> Result<OpenProbe, ProbeFailure> {
        use super::{channels::Priority, sftp::cancellation, timeout};
        if !self.capacity.can_probe() {
            return Err(ProbeFailure::Skipped);
        }
        if was_cancelled(cancelled) {
            return Err(ProbeFailure::Unavailable);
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
            () = cancellation(cancelled) => Err(ProbeFailure::Unavailable),
            result = timeout(PROBE_TIMEOUT, open) => result.ok().flatten().ok_or(ProbeFailure::Unavailable),
        }
    }
}

type OpenProbe = (super::channels::SessionChannel, std::sync::Arc<Slot>);

#[derive(Clone, Copy)]
enum ProbeFailure {
    Skipped,
    Unavailable,
}

impl ProbeFailure {
    fn check<T>(self) -> Check<T> {
        match self {
            Self::Skipped => Check::Skipped,
            Self::Unavailable => Check::Unavailable,
        }
    }
}

fn was_cancelled(signal: &mut Option<oneshot::Receiver<()>>) -> bool {
    signal
        .as_mut()
        .is_some_and(|signal| signal.try_recv() != Err(oneshot::error::TryRecvError::Empty))
}
