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
    let listing = one_slot.acquire(Work::Browse);
    tokio::pin!(listing);
    queued(&mut listing).await;
    assert!(one_slot.bulk_holds_only_slot());
    queued(one_slot.yield_to_browsing(Work::Bulk)).await;
    drop(writer);
    queued(one_slot.acquire(Work::Bulk)).await;
    let _listing = listing.await;
    assert!(!one_slot.bulk_holds_only_slot());
}

#[tokio::test]
async fn two_bulk_owners_leave_room_for_an_interactive_listing() {
    let capacity = Capacity::default();
    capacity.measured(Evidence::Usable(3));
    let _first = capacity.acquire(Work::Bulk).await;
    let _second = capacity.acquire(Work::Bulk).await;
    queued(capacity.acquire(Work::Bulk)).await;
    let _listing = capacity.acquire(Work::Browse).await;
    assert!(!capacity.bulk_holds_only_slot());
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

#[tokio::test]
async fn a_waiting_transfer_preempts_measurement_without_consuming_the_browsing_slot() {
    let capacity = Capacity::default();
    let measurement = capacity.acquire(Work::Measure).await;
    let job = capacity.prioritize_transfer();
    let mut transfer = Box::pin(capacity.acquire(Work::Bulk));
    queued(&mut transfer).await;
    capacity.yield_to_browsing(Work::Measure).await;
    drop(measurement);
    let transfer = transfer.await;
    queued(capacity.acquire(Work::Browse)).await;
    drop(transfer);
    let browse = capacity.acquire(Work::Browse).await;
    drop(browse);
    queued(capacity.acquire(Work::Measure)).await;
    drop(job);
    drop(capacity.acquire(Work::Measure).await);

    let capacity = Capacity::default();
    let measurement = capacity.acquire(Work::Measure).await;
    let job = capacity.prioritize_transfer();
    let mut cancelled = Box::pin(capacity.acquire(Work::Bulk));
    queued(&mut cancelled).await;
    drop(cancelled);
    drop(measurement);
    queued(capacity.acquire(Work::Measure)).await;
    drop(job);
    drop(capacity.acquire(Work::Measure).await);
}
