use std::sync::Arc;

use tokio::{
    sync::oneshot,
    time::{Instant, sleep_until, timeout_at},
};

use super::{Evidence, Slot, Work};
use crate::ssh::{
    Session,
    capabilities::PROBE_TIMEOUT,
    channels::{Priority, SessionChannel},
    sftp::{cancellation, close_channel},
};

const MAX_SLOTS: usize = 4;

pub(in crate::ssh::capabilities) async fn measure(
    session: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> Evidence {
    loop {
        tokio::select! {
            biased;
            () = cancellation(cancelled) => return Evidence::Inconclusive,
            () = session.capacity.wait_for_transfer_end() => {}
        }
        if let Some(evidence) =
            measure_until(session, cancelled, Instant::now() + PROBE_TIMEOUT).await
        {
            return evidence;
        }
    }
}

async fn measure_until(
    session: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    deadline: Instant,
) -> Option<Evidence> {
    let admitted = tokio::select! {
        biased;
        () = cancellation(cancelled) => return Some(Evidence::Inconclusive),
        slot = admission(session, deadline) => slot,
    };
    let Some(measurement) = admitted else {
        return (!session.capacity.transfer_active()).then_some(Evidence::Inconclusive);
    };
    measurement.mark_measurement(deadline);
    let (evidence, channels) = reserve(session, cancelled, deadline, &measurement).await;
    if !release(channels).await {
        return Some(Evidence::Inconclusive);
    }
    // Queued foreground OPENs follow the empty-channel CLOSEs on the wire.
    drop(measurement);
    if matches!(evidence, Some(Evidence::Usable(_))) && !processed(session, deadline).await {
        return Some(Evidence::Inconclusive);
    }
    evidence
}

async fn admission(session: &Session, deadline: Instant) -> Option<Arc<Slot>> {
    if Instant::now() >= deadline {
        return None;
    }
    tokio::select! {
        biased;
        () = sleep_until(deadline) => None,
        slot = session.capacity.acquire(Work::Measure) => Some(slot),
    }
}

async fn reserve(
    session: &Session,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    deadline: Instant,
    measurement: &Arc<Slot>,
) -> (Option<Evidence>, Vec<SessionChannel>) {
    let mut channels = Vec::with_capacity(MAX_SLOTS);
    let opens = async {
        for _ in 0..MAX_SLOTS {
            match session
                .opens
                .open(
                    &session.handle,
                    Priority::Discovery,
                    Some(measurement.clone()),
                )
                .await
            {
                Ok((channel, _)) => channels.push(channel),
                Err(error) if refused(&error) && !channels.is_empty() => {
                    return Evidence::Usable(channels.len());
                }
                Err(_) => return Evidence::Inconclusive,
            }
        }
        Evidence::Usable(MAX_SLOTS)
    };
    let evidence = tokio::select! {
        biased;
        () = cancellation(cancelled) => Some(Evidence::Inconclusive),
        () = session.capacity.yield_to_browsing(Work::Measure) => None,
        result = timeout_at(deadline, opens) => Some(result.unwrap_or(Evidence::Inconclusive)),
    };
    (evidence, channels)
}

fn refused(error: &std::io::Error) -> bool {
    matches!(
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<russh::Error>()),
        Some(russh::Error::ChannelOpenFailure(_))
    )
}

async fn release(channels: Vec<SessionChannel>) -> bool {
    let mut closes = tokio::task::JoinSet::new();
    for channel in channels {
        closes.spawn(close_channel(channel));
    }
    let mut closed = true;
    while let Some(result) = closes.join_next().await {
        closed &= result.is_ok_and(|result| result.is_ok());
    }
    closed
}

async fn processed(session: &Session, deadline: Instant) -> bool {
    // Russh drops its local channel record when it submits CLOSE. Ping orders
    // these empty-channel closes before publishing the extra slots.
    timeout_at(deadline, session.handle.send_ping())
        .await
        .is_ok_and(|result| result.is_ok())
        && !session.is_closed()
}

#[cfg(test)]
mod tests;
