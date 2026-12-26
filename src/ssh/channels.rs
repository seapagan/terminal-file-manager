//! Keep an open confirmation owned after its caller times out or cancels.
use std::{future::Future, io, sync::Arc};
mod handoff;
pub(super) use handoff::UNCONFIRMED_RELEASE;

use russh::{Channel, client};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use super::{
    DISCONNECT_TIMEOUT,
    capabilities::{AbandonedOpen, Slot},
    sftp::close_channel,
    timeout,
};

pub(super) type SessionChannel = Channel<client::Msg>;
pub(super) type OpenedSession = (SessionChannel, Option<Arc<Slot>>);

const FOREGROUND_OPENS: u32 = 4;
pub(super) const ABANDONED_OPEN: &str = "SSH server has not resolved an abandoned channel OPEN. Retry after it resolves, or disconnect and reconnect using Alt+s";

#[derive(Clone, Copy)]
pub(super) enum Priority {
    Foreground,
    Discovery,
}

#[derive(Clone)]
pub(super) struct Openers {
    foreground: Arc<Semaphore>,
    discovery: Arc<Semaphore>,
    stop: watch::Sender<bool>,
    #[cfg(test)]
    pub(super) releases: watch::Sender<usize>,
}

impl Default for Openers {
    fn default() -> Self {
        Self {
            foreground: Arc::new(Semaphore::new(FOREGROUND_OPENS as usize)),
            discovery: Arc::new(Semaphore::new(1)),
            stop: watch::channel(false).0,
            #[cfg(test)]
            releases: watch::Sender::default(),
        }
    }
}

impl Openers {
    pub(super) async fn open<H>(
        &self,
        handle: &Arc<client::Handle<H>>,
        priority: Priority,
        slot: Option<Arc<Slot>>,
    ) -> io::Result<OpenedSession>
    where
        H: client::Handler + Send + Sync + 'static,
    {
        self.open_with(priority, slot, {
            let handle = handle.clone();
            move || async move { handle.channel_open_session().await }
        })
        .await
    }

    pub(super) async fn open_with<F>(
        &self,
        priority: Priority,
        slot: Option<Arc<Slot>>,
        open: impl FnOnce() -> F + Send + 'static,
    ) -> io::Result<OpenedSession>
    where
        F: Future<Output = Result<SessionChannel, russh::Error>> + Send + 'static,
    {
        let permits = match priority {
            Priority::Foreground => &self.foreground,
            Priority::Discovery => &self.discovery,
        };
        let permit = permits.clone().acquire_owned().await.expect("open permits");
        let (reply, result) = oneshot::channel();
        tokio::spawn(own_open(reply, self.stop.subscribe(), slot, permit, open));
        result
            .await
            .map_err(|_| transport_closed())?
            .map(Unclaimed::take)
            .map_err(io::Error::other)
    }

    pub(super) async fn stop(&self) {
        self.retire();
        // The tasks own a handle reference, never the Session or pane owner.
        let _foreground = self.foreground.acquire_many(FOREGROUND_OPENS).await;
        let _discovery = self.discovery.acquire().await;
    }

    pub(super) fn retire(&self) {
        self.stop.send_replace(true);
    }

    pub(super) async fn retired(&self) {
        let _ = self.stop.subscribe().wait_for(|stopped| *stopped).await;
    }
}

pub(super) fn transport_closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "SSH transport closed")
}

async fn own_open<F>(
    mut reply: oneshot::Sender<Result<Unclaimed, russh::Error>>,
    mut stop: watch::Receiver<bool>,
    slot: Option<Arc<Slot>>,
    permit: OwnedSemaphorePermit,
    open: impl FnOnce() -> F,
) where
    F: Future<Output = Result<SessionChannel, russh::Error>>,
{
    if reply.is_closed() {
        return;
    }
    let mut abandoned = None;
    let opened = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => return,
        result = await_open(open(), &mut reply, slot.as_ref(), &mut abandoned) => result,
    };
    // The receiver can also be dropped after send succeeds, before taking the channel.
    let _ = reply.send(opened.map(|channel| {
        Unclaimed(Some(PendingClaim {
            opened: (channel, slot),
            permit,
            stop,
            abandoned,
        }))
    }));
}

async fn await_open(
    opening: impl Future<Output = Result<SessionChannel, russh::Error>>,
    reply: &mut oneshot::Sender<Result<Unclaimed, russh::Error>>,
    slot: Option<&Arc<Slot>>,
    abandoned: &mut Option<AbandonedOpen>,
) -> Result<SessionChannel, russh::Error> {
    tokio::pin!(opening);
    tokio::select! {
        biased;
        result = &mut opening => return result,
        () = reply.closed() => {}
    }
    // Let an in-flight confirmation finish normally before refusing waiters.
    if let Ok(result) = timeout(DISCONNECT_TIMEOUT, &mut opening).await {
        return result;
    }
    *abandoned = slot.map(Slot::abandon_open);
    opening.await
}

struct PendingClaim {
    opened: OpenedSession,
    permit: OwnedSemaphorePermit,
    stop: watch::Receiver<bool>,
    abandoned: Option<AbandonedOpen>,
}

struct Unclaimed(Option<PendingClaim>);

impl Unclaimed {
    fn take(mut self) -> OpenedSession {
        self.0.take().expect("unclaimed channel").opened
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(PendingClaim {
            opened: (channel, slot),
            permit,
            mut stop,
            abandoned,
        }) = self.0.take()
        {
            tokio::spawn(async move {
                let closed = tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    result = close_channel(channel) => result,
                };
                if closed.is_err() && slot.is_some() {
                    let _uncertain = abandoned.or_else(|| slot.as_ref().map(Slot::abandon_open));
                    let _ = stop.wait_for(|stopped| *stopped).await;
                }
                drop((slot, permit));
            });
        }
    }
}

pub(super) fn channel_open_error(error: io::Error) -> io::Error {
    use russh::{ChannelOpenFailure, Error};
    let kind = match error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<Error>())
    {
        Some(Error::ChannelOpenFailure(
            ChannelOpenFailure::ResourceShortage | ChannelOpenFailure::ConnectFailed,
        )) => io::ErrorKind::ResourceBusy,
        Some(
            Error::Disconnect
            | Error::HUP
            | Error::NotAuthenticated
            | Error::UnknownKey
            | Error::KeyChanged { .. }
            | Error::WrongServerSig
            | Error::SendError
            | Error::KeepaliveTimeout
            | Error::InactivityTimeout
            | Error::ConnectionTimeout,
        ) => io::ErrorKind::ConnectionAborted,
        _ => return error,
    };
    io::Error::new(kind, error)
}
