//! Admission for session channels on one authenticated transport.
mod measure;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use tokio::{
    sync::{OnceCell, watch},
    time::{Instant, sleep_until},
};

pub(super) use measure::measure;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Evidence {
    #[default]
    Pending,
    Usable(usize),
    Inconclusive,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ssh) enum Work {
    Browse,
    Ignore,
    Probe,
    Measure,
    Waiting,
    WaitingBulk,
    Bulk,
}

#[derive(Clone)]
pub(in crate::ssh) struct Capacity {
    state: watch::Sender<State>,
    pub(super) evidence: Arc<OnceCell<Evidence>>,
}

struct State {
    limit: usize,
    active: [usize; 7],
    transfers: usize,
    unconfirmed_release: bool,
    measure_deadline: Option<Instant>,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            state: watch::channel(State {
                limit: 1,
                active: [0; 7],
                transfers: 0,
                unconfirmed_release: false,
                measure_deadline: None,
            })
            .0,
            evidence: Arc::default(),
        }
    }
}

impl State {
    fn count(&self, work: Work) -> usize {
        self.active[work as usize]
    }

    fn admits(&self, work: Work) -> bool {
        use Work::{Browse, Bulk, Ignore, Measure, Probe, Waiting, WaitingBulk};
        let browsing = self.count(Browse);
        let background = self.count(Ignore) + self.count(Probe);
        let bulk = self.count(Bulk);
        if self.count(Measure) != 0 || browsing + background + bulk >= self.limit {
            return false;
        }
        match work {
            Browse => browsing < 2,
            Ignore | Probe => self.admits_optional(work, background, bulk, browsing),
            Measure => {
                self.transfers == 0
                    && browsing + background + bulk + self.count(Waiting) + self.count(WaitingBulk)
                        == 0
            }
            Waiting | WaitingBulk => true,
            Bulk => self.admits_bulk(browsing + background + bulk, bulk),
        }
    }

    fn leaves_interactive_slot(&self, occupied: usize) -> bool {
        self.limit == 1 || occupied + 1 < self.limit
    }

    fn admits_optional(&self, work: Work, background: usize, bulk: usize, browsing: usize) -> bool {
        (bulk == 0 || self.leaves_interactive_slot(browsing + background + bulk))
            && self.admits_background(work, background)
    }

    fn admits_bulk(&self, occupied: usize, bulk: usize) -> bool {
        bulk < self.limit.saturating_sub(1).max(1)
            && self.leaves_interactive_slot(occupied)
            && self.count(Work::Waiting) == 0
    }

    fn admits_background(&self, work: Work, background: usize) -> bool {
        use Work::{Ignore, Probe, Waiting};
        let reserved = self.limit.saturating_sub(1).clamp(1, 2);
        self.count(Waiting) + self.count(Work::WaitingBulk) == 0
            && background < (self.limit - reserved).max(1)
            && self.count(work) == 0
            && (work == Ignore || self.limit > 1 && work == Probe)
    }
}

impl Capacity {
    pub(in crate::ssh) async fn acquire(&self, work: Work) -> Arc<Slot> {
        let mut changes = self.state.subscribe();
        let _waiting = match work {
            Work::Browse => Some(self.enter(Work::Waiting)),
            Work::Bulk => Some(self.enter(Work::WaitingBulk)),
            _ => None,
        };
        loop {
            if self.state.send_if_modified(|state| {
                if !state.admits(work) {
                    return false;
                }
                state.active[work as usize] += 1;
                true
            }) {
                return Arc::new(Slot {
                    capacity: self.clone(),
                    work,
                });
            }
            let _ = changes.changed().await;
        }
    }

    fn enter(&self, work: Work) -> Slot {
        self.state
            .send_modify(|state| state.active[work as usize] += 1);
        Slot {
            capacity: self.clone(),
            work,
        }
    }

    pub(in crate::ssh) fn prioritize_transfer(&self) -> TransferGuard {
        self.state.send_modify(|state| state.transfers += 1);
        TransferGuard(self.clone())
    }

    pub(in crate::ssh) async fn wait_for_transfer_end(&self) {
        let _ = self
            .state
            .subscribe()
            .wait_for(|state| state.transfers == 0)
            .await;
    }

    pub(in crate::ssh) fn transfer_active(&self) -> bool {
        self.state.borrow().transfers != 0
    }

    pub(in crate::ssh) async fn yield_to_browsing(&self, work: Work) {
        if matches!(work, Work::Browse | Work::Bulk) {
            return std::future::pending().await;
        }
        let _ = self
            .state
            .subscribe()
            .wait_for(|state| {
                (state.count(Work::Waiting) > 0
                    || work == Work::Measure
                        && (state.count(Work::WaitingBulk) > 0 || state.transfers > 0))
                    && (work == Work::Measure || work == Work::Ignore && state.limit == 1)
            })
            .await;
    }

    pub(super) fn measured(&self, evidence: Evidence) {
        if let Evidence::Usable(limit) = evidence {
            self.state.send_modify(|state| state.limit = limit);
        }
    }

    pub(in crate::ssh) fn bulk_holds_only_slot(&self) -> bool {
        let state = self.state.borrow();
        state.limit == 1 && state.count(Work::Bulk) != 0
    }

    pub(super) fn usable(&self) -> usize {
        self.state.borrow().limit
    }

    pub(super) fn can_probe(&self) -> bool {
        self.usable() > 1
    }

    pub(in crate::ssh) async fn wait_for_unconfirmed_release(&self, work: Work) {
        if !matches!(work, Work::Browse | Work::Bulk) {
            return std::future::pending().await;
        }
        let _ = self
            .state
            .subscribe()
            .wait_for(|state| state.unconfirmed_release)
            .await;
    }

    pub(in crate::ssh) async fn wait_for_overdue_measurement(&self) {
        let mut changes = self.state.subscribe();
        loop {
            let deadline = changes
                .wait_for(|state| state.measure_deadline.is_some())
                .await
                .expect("capacity state is owned")
                .measure_deadline
                .expect("measurement deadline");
            tokio::select! {
                biased;
                _ = changes.changed() => {}
                () = sleep_until(deadline) => return,
            }
        }
    }
}

pub(in crate::ssh) struct Slot {
    capacity: Capacity,
    work: Work,
}

pub(crate) struct TransferGuard(Capacity);

impl Drop for TransferGuard {
    fn drop(&mut self) {
        self.0.state.send_modify(|state| state.transfers -= 1);
    }
}

impl Slot {
    fn mark_measurement(&self, deadline: Instant) {
        self.capacity
            .state
            .send_modify(|state| state.measure_deadline = Some(deadline));
    }

    pub(in crate::ssh) fn is_sole(&self) -> bool {
        self.capacity.state.borrow().limit == 1
    }

    pub(in crate::ssh) fn mark_unconfirmed_release(&self) {
        self.capacity
            .state
            .send_modify(|state| state.unconfirmed_release = true);
    }

    pub(in crate::ssh) fn retain_uncertain_slot(&self) {
        self.capacity.state.send_modify(|state| {
            state.limit = state.limit.saturating_sub(1).max(1);
        });
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.capacity.state.send_modify(|state| {
            state.active[self.work as usize] -= 1;
            if matches!(self.work, Work::Browse | Work::Ignore | Work::Bulk) {
                state.unconfirmed_release = false;
            }
            if self.work == Work::Measure {
                state.measure_deadline = None;
            }
        });
    }
}
