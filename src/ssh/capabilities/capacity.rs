//! Prove that optional work leaves enough session slots for both panes.
use std::sync::Arc;

use tokio::{
    sync::{RwLock, Semaphore, oneshot},
    time::{Instant, timeout_at},
};

use super::{PROBE_TIMEOUT, Session};
use crate::ssh::{
    channels::{Priority, SessionChannel},
    sftp::{cancellation, close_channel},
};

// Two panes can list concurrently while the shared ignore cache loads rules.
const FOREGROUND_SLOTS: usize = 3;

pub(in crate::ssh) struct Capacity {
    pub(in crate::ssh) policy: RwLock<bool>,
    pub(in crate::ssh) foreground: Arc<Semaphore>,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            policy: RwLock::new(false),
            foreground: Arc::new(Semaphore::new(FOREGROUND_SLOTS)),
        }
    }
}

pub(super) async fn open_probe(
    session: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> Option<SessionChannel> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut policy = tokio::select! {
        biased;
        () = cancellation(cancelled) => return None,
        guard = timeout_at(deadline, session.capacity.policy.write()) => guard.ok()?,
    };
    let mut spares = [None, None, None];
    let probe = reserve(session, cancelled, deadline, &mut spares).await;
    let [first, second, third] = spares;
    let (first, second, third) = tokio::join!(release(first), release(second), release(third));
    // Russh removes locally closed channels before delivering their peer CLOSE.
    // An ordered ping confirms the server processed the unused-channel closes.
    let processed = timeout_at(deadline, session.handle.send_ping())
        .await
        .is_ok_and(|result| result.is_ok());
    let channel = probe?;
    if first && second && third && processed {
        *policy = true;
        Some(channel)
    } else {
        drop(policy);
        let _ = close_channel(channel).await;
        None
    }
}

async fn reserve(
    session: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    deadline: Instant,
    spares: &mut [Option<SessionChannel>; FOREGROUND_SLOTS],
) -> Option<SessionChannel> {
    let opens = async {
        for spare in spares {
            *spare = Some(
                session
                    .opens
                    .open(&session.handle, Priority::Discovery, None)
                    .await
                    .ok()?
                    .0,
            );
        }
        session
            .opens
            .open(&session.handle, Priority::Discovery, None)
            .await
            .ok()
            .map(|(channel, _)| channel)
    };
    tokio::select! {
        biased;
        () = cancellation(cancelled) => None,
        result = timeout_at(deadline, opens) => result.ok().flatten(),
    }
}

async fn release(channel: Option<SessionChannel>) -> bool {
    match channel {
        Some(channel) => close_channel(channel).await.is_ok(),
        None => false,
    }
}
