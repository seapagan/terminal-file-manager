use super::*;

async fn queued<T>(future: impl Future<Output = T>) {
    tokio::select! {
        biased;
        _ = future => panic!("work entered a reserved slot"),
        () = std::future::ready(()) => {}
    }
}

#[tokio::test]
async fn a_single_slot_yields_idle_ignore_work_to_a_waiting_listing() {
    let capacity = Capacity::default();
    capacity.measured(Evidence::Usable(1));
    let ignore = capacity.acquire(Work::Ignore).await;
    let listing = capacity.acquire(Work::Browse);
    tokio::pin!(listing);
    queued(&mut listing).await;
    capacity.yield_to_browsing(Work::Ignore).await;
    drop(ignore);
    queued(capacity.acquire(Work::Ignore)).await;
    let _listing = listing.await;
    queued(capacity.acquire(Work::Probe)).await;
}

#[tokio::test]
async fn optional_work_leaves_the_measured_browsing_slots_available() {
    for limit in 2..=4 {
        let capacity = Capacity::default();
        capacity.measured(Evidence::Usable(limit));
        let probe = capacity.acquire(Work::Probe).await;
        let _browse = capacity.acquire(Work::Browse).await;
        match limit {
            2 => queued(capacity.acquire(Work::Browse)).await,
            3 => {
                let _other = capacity.acquire(Work::Browse).await;
                queued(capacity.acquire(Work::Ignore)).await;
            }
            4 => {
                let _other = capacity.acquire(Work::Browse).await;
                let _ignore = capacity.acquire(Work::Ignore).await;
            }
            _ => unreachable!(),
        }
        probe.retain_uncertain_slot();
        drop(probe);
        assert_eq!(capacity.usable(), limit - 1);
        if limit == 2 {
            assert!(!capacity.can_probe());
            queued(capacity.acquire(Work::Browse)).await;
        }
    }
}

#[tokio::test]
async fn bulk_work_reserves_a_measured_listing_slot_without_preempting_its_writer() {
    let capacity = Capacity::default();
    capacity.measured(Evidence::Usable(2));
    let writer = capacity.acquire(Work::Bulk).await;
    queued(capacity.acquire(Work::Bulk)).await;
    let listing = capacity.acquire(Work::Browse).await;
    queued(capacity.acquire(Work::Bulk)).await;
    drop(listing);
    drop(writer);
    let _next_writer = capacity.acquire(Work::Bulk).await;

    let one_slot = Capacity::default();
    let writer = one_slot.acquire(Work::Bulk).await;
    queued(one_slot.acquire(Work::Browse)).await;
    drop(writer);
    let _listing = one_slot.acquire(Work::Browse).await;
}

#[tokio::test]
async fn optional_work_cannot_consume_the_interactive_slot_around_bulk_admission() {
    let capacity = Capacity::default();
    capacity.measured(Evidence::Usable(2));
    let writer = capacity.acquire(Work::Bulk).await;
    queued(capacity.acquire(Work::Ignore)).await;
    queued(capacity.acquire(Work::Probe)).await;
    let listing = capacity.acquire(Work::Browse).await;
    drop(listing);
    drop(writer);

    let optional = capacity.acquire(Work::Ignore).await;
    queued(capacity.acquire(Work::Bulk)).await;
    drop(optional);
    let _writer = capacity.acquire(Work::Bulk).await;
}

#[tokio::test]
async fn a_waiting_listing_preempts_an_idle_measurement_and_unblocks_on_cancel() {
    let capacity = Capacity::default();
    let measurement = capacity.acquire(Work::Measure).await;
    let listing = capacity.acquire(Work::Browse);
    tokio::pin!(listing);
    queued(&mut listing).await;
    capacity.yield_to_browsing(Work::Measure).await;
    drop(measurement);
    let listing = listing.await;
    queued(capacity.acquire(Work::Measure)).await;
    drop(listing);
    let _measurement = capacity.acquire(Work::Measure).await;
}
