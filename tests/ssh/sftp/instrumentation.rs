use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ListingStatus {
    Opened,
    HandleClosed,
    SubsystemEnded,
}

#[derive(Debug)]
pub(super) struct ListingEvent {
    pub(super) connection: &'static str,
    pub(super) channel: ChannelId,
    pub(super) path: SftpString,
    pub(super) status: ListingStatus,
}

pub(super) type ListingTrace = (&'static str, UnboundedSender<ListingEvent>);

pub(super) async fn listing_event(
    trace: &mut UnboundedReceiver<ListingEvent>,
    connection: &str,
    path: &[u8],
    status: ListingStatus,
) -> ChannelId {
    let event = timeout(LIMIT, trace.recv()).await.unwrap().unwrap();
    assert_eq!(event.connection, connection, "{event:?}");
    assert_eq!(event.path.as_bytes(), path, "{event:?}");
    assert_eq!(event.status, status, "{event:?}");
    event.channel
}

pub(super) async fn completed_listing(
    trace: &mut UnboundedReceiver<ListingEvent>,
    connection: &str,
    path: &[u8],
) -> ChannelId {
    let channel = listing_event(trace, connection, path, ListingStatus::Opened).await;
    for status in [ListingStatus::HandleClosed, ListingStatus::SubsystemEnded] {
        assert_eq!(
            listing_event(trace, connection, path, status).await,
            channel
        );
    }
    channel
}
