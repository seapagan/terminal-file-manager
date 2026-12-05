//! Keep an open confirmation owned after its caller times out or cancels.
use std::{io, sync::Arc};
mod handoff;
pub(super) use handoff::UNCONFIRMED_RELEASE;

use russh::{Channel, client};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use super::{capabilities::Slot, sftp::close_channel};

pub(super) type SessionChannel = Channel<client::Msg>;
pub(super) type OpenedSession = (SessionChannel, Option<Arc<Slot>>);

const FOREGROUND_OPENS: u32 = 4;

#[derive(Clone, Copy)]
pub(super) enum Priority {
    Foreground,
    Discovery,
}

pub(super) struct Openers {
    foreground: Arc<Semaphore>,
    discovery: Arc<Semaphore>,
    stop: watch::Sender<bool>,
}

impl Default for Openers {
    fn default() -> Self {
        Self {
            foreground: Arc::new(Semaphore::new(FOREGROUND_OPENS as usize)),
            discovery: Arc::new(Semaphore::new(1)),
            stop: watch::channel(false).0,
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
        let permits = match priority {
            Priority::Foreground => &self.foreground,
            Priority::Discovery => &self.discovery,
        };
        let permit = permits.clone().acquire_owned().await.expect("open permits");
        let (reply, result) = oneshot::channel();
        let handle = handle.clone();
        let mut stop = self.stop.subscribe();
        tokio::spawn(async move {
            if reply.is_closed() {
                return;
            }
            let opened = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => None,
                opened = handle.channel_open_session() => Some(opened),
            };
            drop(handle);
            // A reply can also be dropped after send succeeds, before it is claimed.
            if let Some(opened) = opened {
                let _ = reply.send(opened.map(|channel| Unclaimed::new((channel, slot), permit)));
            }
        });
        result
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "SSH transport closed"))?
            .map(Unclaimed::take)
            .map_err(io::Error::other)
    }

    pub(super) async fn stop(&self) {
        self.stop.send_replace(true);
        // The tasks own a handle reference, never the Session or pane owner.
        let _foreground = self.foreground.acquire_many(FOREGROUND_OPENS).await;
        let _discovery = self.discovery.acquire().await;
    }
}

struct Unclaimed(Option<(OpenedSession, OwnedSemaphorePermit)>);

impl Unclaimed {
    fn new(opened: OpenedSession, permit: OwnedSemaphorePermit) -> Self {
        Self(Some((opened, permit)))
    }

    fn take(mut self) -> OpenedSession {
        self.0.take().expect("unclaimed channel").0
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(((channel, slot), permit)) = self.0.take() {
            tokio::spawn(async move {
                let _ = close_channel(channel).await;
                drop((slot, permit));
            });
        }
    }
}
