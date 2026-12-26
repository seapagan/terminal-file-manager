//! Local SFTP slot admission and the independent wire OPEN deadline.
use std::{io, sync::Arc};

use tokio::{
    sync::oneshot,
    time::{Instant, timeout_at},
};

use super::{cancellation, interrupted, yielded};
use crate::ssh::{
    CONNECT_TIMEOUT, Session,
    capabilities::{Slot, Work},
    channels::{
        ABANDONED_OPEN, OpenedSession, UNCONFIRMED_RELEASE, channel_open_error, transport_closed,
    },
    timed_out,
};

const MEASUREMENT_PENDING: &str = "SSH server has not confirmed a channel opened to measure session capacity. Retry after confirmation, or disconnect and reconnect using Alt+s";

impl Session {
    pub(super) async fn acquire_sftp(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> io::Result<OpenedSession> {
        self.admit_sftp(kind, cancelled, None).await
    }

    pub(super) async fn acquire_sftp_bounded(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> io::Result<OpenedSession> {
        self.admit_sftp(kind, cancelled, Some(Instant::now() + CONNECT_TIMEOUT))
            .await
    }

    async fn admit_sftp(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
        limit: Option<Instant>,
    ) -> io::Result<OpenedSession> {
        tokio::select! {
            biased;
            () = cancellation(cancelled) => Err(interrupted()),
            () = self.opens.retired() => Err(transport_closed()),
            () = self.capacity.wait_for_unconfirmed_release(kind) => Err(busy(UNCONFIRMED_RELEASE)),
            () = self.capacity.wait_for_overdue_measurement() => Err(busy(MEASUREMENT_PENDING)),
            opened = self.admit_and_open(kind, limit) => opened,
        }
    }

    async fn admit_and_open(
        &self,
        kind: Work,
        limit: Option<Instant>,
    ) -> io::Result<OpenedSession> {
        let local = self.wait_for_sftp_slot(kind);
        let slot = match limit {
            Some(deadline) => timeout_at(deadline, local)
                .await
                .map_err(|_| timed_out("Waiting for an SSH channel slot for SFTP timed out"))??,
            None => local.await?,
        };
        let open_deadline = Instant::now() + CONNECT_TIMEOUT;
        let deadline = limit.map_or(open_deadline, |limit| limit.min(open_deadline));
        timeout_at(deadline, self.open_sftp(kind, slot))
            .await
            .map_err(|_| timed_out("Opening the SSH channel for SFTP timed out"))?
    }

    async fn wait_for_sftp_slot(&self, kind: Work) -> io::Result<Arc<Slot>> {
        tokio::select! {
            biased;
            slot = self.capacity.acquire(kind) => Ok(slot),
            () = self.capacity.wait_for_abandoned_open(kind) => Err(busy(ABANDONED_OPEN)),
        }
    }

    async fn open_sftp(&self, kind: Work, slot: Arc<Slot>) -> io::Result<OpenedSession> {
        tokio::select! {
            biased;
            () = self.capacity.yield_to_browsing(kind) => Err(yielded()),
            result = self.open_foreground_channel(slot) => result.map_err(|error| {
                let error = channel_open_error(error);
                io::Error::new(error.kind(), format!("Could not open SSH channel for SFTP: {error}"))
            }),
        }
    }
}

fn busy(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::ResourceBusy, detail)
}
