//! Keep the only session slot owned until the SFTP subsystem releases it.
use std::{future::Future, io, sync::Arc, time::Duration};

use russh::ChannelMsg;
use tokio::sync::oneshot;

use super::{OpenedSession, Openers, Priority, SessionChannel, Slot};
use crate::ssh::{Session, timed_out, timeout};

pub(in crate::ssh) const UNCONFIRMED_RELEASE: &str = "SSH server has not released its only session slot. Retry when the remote SFTP subsystem finishes";

impl Session {
    pub(in crate::ssh) async fn open_foreground_channel(
        &self,
        slot: Arc<Slot>,
    ) -> io::Result<OpenedSession> {
        if slot.is_sole() && self.is_openssh() {
            // OpenSSH reclaims the slot after processing its input batch.
            // A round trip separates the reciprocal CLOSE and the next OPEN.
            self.handle.send_ping().await.map_err(io::Error::other)?;
            if self.handle.is_closed() {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
        self.opens
            .open(&self.handle, Priority::Foreground, Some(slot))
            .await
    }
}

impl Openers {
    pub(in crate::ssh) fn finish_release(
        &self,
        channel: SessionChannel,
        slot: Arc<Slot>,
        eof_sent: bool,
        budget: Duration,
    ) -> impl Future<Output = io::Result<()>> + use<> {
        #[cfg(test)]
        self.releases.send_modify(|count| *count += 1);
        let (report, result) = oneshot::channel();
        let mut stop = self.stop.subscribe();
        tokio::spawn(async move {
            let release = peer_release(channel, eof_sent);
            let stopped = stop.wait_for(|stopped| *stopped);
            tokio::pin!(release, stopped);
            let result = tokio::select! {
                biased;
                _ = &mut stopped => Ok(Err(transport_closed())),
                status = timeout(budget, &mut release) => status,
            };
            match result {
                Ok(result) => {
                    drop(slot);
                    let _ = report.send(result);
                }
                Err(_) => {
                    slot.mark_unconfirmed_release();
                    let _ = report.send(Err(timed_out(UNCONFIRMED_RELEASE)));
                    // Keep draining one channel without owning the Session.
                    tokio::select! {
                        _ = &mut stopped => {}
                        _ = &mut release => {}
                    }
                }
            }
        });
        async move { result.await.map_err(|_| transport_closed())? }
    }
}

async fn peer_release(channel: SessionChannel, eof_sent: bool) -> io::Result<()> {
    let (mut reader, writer) = channel.split();
    let closed = async {
        while let Some(message) = reader.wait().await {
            if matches!(message, ChannelMsg::Close) {
                // Russh queues the reciprocal CLOSE when it receives this.
                return Ok(());
            }
        }
        Err(transport_closed())
    };
    tokio::pin!(closed);
    tokio::select! {
        result = &mut closed => result,
        sent = writer.eof(), if !eof_sent => {
            sent.map_err(|_| transport_closed())?;
            closed.await
        }
    }
}

fn transport_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "SSH transport closed during SFTP channel release",
    )
}
