mod handoff;
mod payload;
mod primitives;
pub(super) mod rules;
mod staging;
pub(crate) use primitives::SftpDownloadScope;
pub use primitives::SftpMetadata;
pub(crate) use staging::PayloadProgress;
#[cfg(test)]
pub(crate) use staging::copy_peer;
pub use staging::{
    SftpCommit, SftpMutation, SftpPublication, SftpPublicationFailure, SftpReceipt, SftpRequest,
    SftpRequestIssue, SftpStage, SftpStageFailure, SftpStageOptions, SftpVerification,
    SftpWriteRange, SftpWriterState,
};
pub(crate) use staging::{SftpTrashFailure, SftpTrashPhase, SftpTrashRequest};
pub(crate) use staging::{private_sibling, private_sibling_name};
#[cfg(test)]
mod tests;

use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use russh::{Channel, ChannelMsg, client};
use russh_sftp::{
    client::{SftpSession, error::Error, fs::ReadDir},
    protocol::{FileType, SftpString, Status, StatusCode},
};
use tokio::{
    io::{DuplexStream, copy_bidirectional, duplex},
    sync::oneshot,
};

use self::handoff::Subsystem;

use super::{
    CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, Session,
    capabilities::Work,
    channels::{OpenedSession, Priority, SessionChannel, UNCONFIRMED_RELEASE, channel_open_error},
    timed_out, timeout,
};

const SFTP_STREAM_BUFFER: usize = 64 * 1024;
const MEASUREMENT_PENDING: &str = "SSH server has not confirmed a channel opened to measure session capacity. Retry after confirmation, or disconnect and reconnect using Alt+s";

enum Target<'a> {
    List(&'a [u8]),
    Resolve(&'a [u8]),
    Activate(&'a [u8]),
}

type Directory = (SftpString, ReadDir);

fn require_directory(result: Option<Directory>) -> io::Result<Directory> {
    result.ok_or_else(|| io::Error::other("Expected an SFTP directory listing"))
}

impl Session {
    /// List one directory over a dedicated SFTP channel.
    ///
    /// Pass the exact remote path bytes or `None` to resolve the server's
    /// initial directory with REALPATH ".". The returned path and entry names
    /// preserve the bytes; the entry attributes retain their optional fields.
    ///
    /// # Errors
    /// Returns an error if the server refuses SFTP, the listing fails, or
    /// negotiation, listing or channel shutdown exceeds its deadline.
    pub async fn list_sftp(&self, path: Option<&[u8]>) -> io::Result<(SftpString, ReadDir)> {
        let target = path.map_or(Target::Resolve(b"."), Target::List);
        require_directory(self.list_sftp_path(target, None).await?)
    }

    /// List an exact operation directory with the caller's cancellation signal.
    pub(crate) async fn list_sftp_operation(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Directory> {
        require_directory(self.list_sftp_path(Target::List(path), cancelled).await?)
    }

    /// List the initial browser location, resolving explicit relative paths on the server.
    ///
    /// # Errors
    /// Returns an error if path resolution, listing, or channel shutdown fails.
    pub async fn list_sftp_start(&self, path: Option<&[u8]>) -> io::Result<(SftpString, ReadDir)> {
        require_directory(
            self.list_sftp_path(Target::Resolve(path.unwrap_or(b".")), None)
                .await?,
        )
    }

    pub(crate) async fn initial_sftp(
        &self,
        cancelled: oneshot::Receiver<()>,
    ) -> io::Result<Directory> {
        require_directory(
            self.list_sftp_path(Target::Resolve(b"."), Some(cancelled))
                .await?,
        )
    }

    pub(crate) async fn browse_sftp(
        &self,
        path: &[u8],
        activate: bool,
        cancelled: oneshot::Receiver<()>,
    ) -> io::Result<Option<ReadDir>> {
        let target = if activate {
            Target::Activate(path)
        } else {
            Target::List(path)
        };
        self.list_sftp_path(target, Some(cancelled))
            .await
            .map(|listing| listing.map(|(_, entries)| entries))
    }

    pub(crate) fn sftp_listing_waits_for_bulk(&self) -> bool {
        self.capacity.bulk_holds_only_slot()
    }

    async fn list_sftp_path(
        &self,
        target: Target<'_>,
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Option<Directory>> {
        self.with_sftp(Work::Browse, &mut cancelled, async |sftp| {
            timeout(CONNECT_TIMEOUT, list_directory(sftp, target))
                .await
                .unwrap_or_else(|_| Err(timed_out("SFTP directory listing timed out")))
        })
        .await
    }

    async fn with_sftp<T>(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
        work: impl AsyncFnOnce(&SftpSession) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_sftp_stream(kind, cancelled, async |stream| {
            sftp_over_stream(stream, work).await
        })
        .await
    }

    pub(crate) async fn with_sftp_browse<T>(
        &self,
        mut cancelled: Option<oneshot::Receiver<()>>,
        work: impl AsyncFnOnce(&SftpSession) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_sftp(Work::Browse, &mut cancelled, work).await
    }

    async fn with_sftp_stream<T>(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
        work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let opened = self.acquire_sftp(kind, cancelled).await?;
        self.exchange_sftp(opened, kind, true, (cancelled, None), work)
            .await
    }

    async fn acquire_sftp(
        &self,
        kind: Work,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> io::Result<OpenedSession> {
        tokio::select! {
            biased;
            () = cancellation(cancelled) => Err(interrupted()),
            () = self.capacity.wait_for_unconfirmed_release(kind) => {
                Err(io::Error::new(io::ErrorKind::ResourceBusy, UNCONFIRMED_RELEASE))
            }
            () = self.capacity.wait_for_overdue_measurement() => {
                Err(io::Error::new(io::ErrorKind::ResourceBusy, MEASUREMENT_PENDING))
            }
            opened = timeout(CONNECT_TIMEOUT, self.open_sftp(kind)) => {
                let error = || timed_out("Opening the SSH channel for SFTP timed out");
                opened.map_err(|_| error())?
            }
        }
    }

    async fn exchange_sftp<T>(
        &self,
        (mut channel, slot): OpenedSession,
        kind: Work,
        handoff_on_cancel: bool,
        (cancelled, drain): (&mut Option<oneshot::Receiver<()>>, Option<&AtomicBool>),
        work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let openssh = self.is_openssh();
        let cancellable = handoff_on_cancel && cancelled.is_some();
        let track_close = openssh || kind == Work::Ignore || cancellable;
        let mut subsystem = (track_close && slot.as_deref().is_some_and(|slot| slot.is_sole()))
            .then(Subsystem::default);
        let result = sftp_exchange(
            &mut channel,
            cancelled,
            CONNECT_TIMEOUT,
            self.capacity.yield_to_browsing(kind),
            subsystem.as_mut(),
            drain,
            async |stream| {
                tokio::select! {
                    biased;
                    () = self.capacity.yield_to_browsing(kind) => Err(yielded()),
                    result = work(stream) => result,
                }
            },
        )
        .await;
        let handoff =
            subsystem.filter(|_| openssh || kind == Work::Ignore || was_interrupted(&result));
        self.finish_sftp((channel, slot), handoff, result).await
    }

    async fn finish_sftp<T>(
        &self,
        (channel, slot): OpenedSession,
        subsystem: Option<Subsystem>,
        result: io::Result<T>,
    ) -> io::Result<T> {
        if let Some(subsystem) = subsystem.filter(|subsystem| subsystem.needs_close) {
            let release = self.opens.finish_release(
                channel,
                slot.expect("SFTP handoff holds its slot"),
                subsystem.eof_sent,
                DISCONNECT_TIMEOUT,
            );
            if was_interrupted(&result) {
                // The release task holds the slot without keeping the pane's connection alive.
                return result;
            }
            let closed = release.await;
            if has_yielded(&result) {
                return closed.and(result);
            }
            return result.and_then(|value| closed.map(|()| value));
        }
        let closed = close_channel(channel).await;
        result.and_then(|value| closed.map(|()| value))
    }
}

pub(super) async fn use_sftp_stream<T>(
    mut channel: SessionChannel,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    budget: Duration,
    work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
) -> io::Result<T> {
    let result = sftp_exchange(
        &mut channel,
        cancelled,
        budget,
        std::future::pending(),
        None,
        None,
        work,
    )
    .await;
    let closed = close_channel(channel).await;
    result.and_then(|value| closed.map(|()| value))
}

async fn sftp_exchange<T>(
    channel: &mut SessionChannel,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    budget: Duration,
    yield_slot: impl Future<Output = ()>,
    mut subsystem: Option<&mut Subsystem>,
    drain: Option<&AtomicBool>,
    work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
) -> io::Result<T> {
    tokio::select! {
        biased;
        () = cancellation(cancelled) => Err(interrupted()),
        () = yield_slot => Err(yielded()),
        result = timeout(budget, request_sftp(channel, subsystem.as_deref_mut())) => {
            result.unwrap_or_else(|_| Err(timed_out("SFTP subsystem request timed out")))
        }
    }?;
    exchange(channel, cancelled, subsystem, drain, work).await
}

async fn exchange<T>(
    channel: &mut Channel<client::Msg>,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    subsystem: Option<&mut Subsystem>,
    drain: Option<&AtomicBool>,
    work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
) -> io::Result<T> {
    let can_defer_close = drain.is_some() && subsystem.is_some();
    let (stream, mut bridge) = duplex(SFTP_STREAM_BUFFER);
    let forward = async {
        let result = match subsystem {
            Some(subsystem) => subsystem.forward(channel, bridge).await,
            None => {
                let writer = channel.make_writer();
                let mut channel = tokio::io::join(channel.make_reader(), writer);
                copy_bidirectional(&mut bridge, &mut channel)
                    .await
                    .map(|_| ())
            }
        };
        result.map_err(|error| {
            io::Error::new(error.kind(), format!("SFTP channel I/O failed: {error}"))
        })
    };
    let operation = work(stream);
    tokio::pin!(forward, operation);
    let finish = async {
        let (operation, closed) = tokio::select! {
            result = &mut operation => {
                if has_yielded(&result) || can_defer_close && was_interrupted(&result) {
                    return result;
                }
                let closed = timeout(DISCONNECT_TIMEOUT, &mut forward)
                    .await
                    .unwrap_or_else(|_| Err(timed_out("SFTP channel closure timed out")));
                (result, closed)
            }
            closed = &mut forward => (operation.await, closed),
        };
        operation.and_then(|operation| closed.map(|()| operation))
    };
    tokio::pin!(finish);
    tokio::select! {
        biased;
        () = cancellation(cancelled) => drain_exchange(drain, &mut finish).await,
        result = &mut finish => result,
    }
}

async fn drain_exchange<T>(
    drain: Option<&AtomicBool>,
    finish: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    if let Some(stopping) = drain {
        stopping.store(true, Ordering::Relaxed);
        if let Ok(result) = timeout(DISCONNECT_TIMEOUT / 2, finish).await {
            return result;
        }
    }
    Err(interrupted())
}

pub(super) async fn close_channel(channel: Channel<client::Msg>) -> io::Result<()> {
    let (reader, writer) = channel.split();
    let close = writer.close();
    tokio::pin!(close);
    let deadline = tokio::time::Instant::now() + DISCONNECT_TIMEOUT;
    let submitted = match timeout(DISCONNECT_TIMEOUT / 2, &mut close).await {
        Ok(result) => result,
        Err(_) => {
            // russh may be blocked delivering data to this unread channel.
            drop(reader);
            tokio::time::timeout_at(deadline, close)
                .await
                .map_err(|_| timed_out("SFTP channel closure timed out"))?
        }
    };
    submitted
        .map_err(|error| io::Error::other(format!("Could not close the SFTP channel: {error}")))
}

async fn sftp_over_stream<T>(
    stream: DuplexStream,
    work: impl AsyncFnOnce(&SftpSession) -> io::Result<T>,
) -> io::Result<T> {
    let sftp = timeout(CONNECT_TIMEOUT, SftpSession::new(stream))
        .await
        .map_err(|_| timed_out("SFTP initialization timed out"))?
        .map_err(|error| sftp_error("SFTP initialization", error))?;
    let result = work(&sftp).await;
    let closed = sftp
        .close()
        .await
        .map_err(|error| sftp_error("SFTP close", error));
    result.and_then(|result| closed.map(|()| result))
}

impl Session {
    async fn open_sftp(&self, kind: Work) -> io::Result<OpenedSession> {
        let slot = self.capacity.acquire(kind).await;
        let opening = async {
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
        };
        tokio::select! {
            biased;
            () = self.capacity.yield_to_browsing(kind) => Err(yielded()),
            result = opening => result.map_err(|error| {
                let error = channel_open_error(error);
                io::Error::new(error.kind(), format!("Could not open SSH channel for SFTP: {error}"))
            }),
        }
    }
}

pub(super) async fn cancellation(signal: &mut Option<oneshot::Receiver<()>>) {
    if let Some(signal) = signal {
        let _ = signal.await;
    } else {
        std::future::pending().await
    }
}

fn has_yielded<T>(result: &io::Result<T>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
}

fn was_interrupted<T>(result: &io::Result<T>) -> bool {
    result
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
}

fn yielded() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "SFTP background work yielded to browsing",
    )
}

pub(super) fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "SFTP request was superseded")
}

async fn request_sftp(
    channel: &mut Channel<client::Msg>,
    mut subsystem: Option<&mut Subsystem>,
) -> io::Result<()> {
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| io::Error::new(io::ErrorKind::BrokenPipe, error))?;
    Subsystem::set_needs_close(&mut subsystem, true);
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => {
                Subsystem::set_needs_close(&mut subsystem, false);
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "SSH server refused the SFTP subsystem",
                ));
            }
            Some(ChannelMsg::Eof) => break,
            Some(ChannelMsg::Close) | None => {
                Subsystem::set_needs_close(&mut subsystem, false);
                break;
            }
            _ => {}
        }
    }
    Err(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "SSH channel closed before the SFTP subsystem started",
    ))
}

async fn list_directory(sftp: &SftpSession, target: Target<'_>) -> io::Result<Option<Directory>> {
    let path = match target {
        Target::List(path) => SftpString::from(path),
        Target::Resolve(path) => sftp
            .canonicalize(SftpString::from(path))
            .await
            .map_err(|error| sftp_error("Resolving the initial SFTP directory", error))?,
        Target::Activate(raw) => {
            let path = SftpString::from(raw);
            if !directory_target(sftp, &path).await? {
                return Ok(None);
            }
            path
        }
    };
    let entries = sftp
        .read_dir(path.clone())
        .await
        .map_err(|error| sftp_error("SFTP directory listing", error))?;
    Ok(Some((path, entries)))
}

async fn directory_target(sftp: &SftpSession, path: &SftpString) -> io::Result<bool> {
    let attributes = sftp
        .metadata(path.clone())
        .await
        .map_err(|error| sftp_error("Resolving the SFTP target", error))?;
    match attributes.file_type() {
        FileType::Dir => Ok(true),
        FileType::File => Ok(false),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "SFTP target type is unavailable or unsupported",
        )),
    }
}

pub(crate) fn sftp_error(operation: &str, error: Error) -> io::Error {
    let kind = match &error {
        Error::Timeout => io::ErrorKind::TimedOut,
        Error::IO(_) | Error::UnexpectedBehavior(_) => io::ErrorKind::BrokenPipe,
        Error::UnexpectedPacket => io::ErrorKind::InvalidData,
        Error::Status(status) => match status.status_code {
            StatusCode::PermissionDenied => io::ErrorKind::PermissionDenied,
            StatusCode::NoSuchFile => io::ErrorKind::NotFound,
            StatusCode::NoConnection | StatusCode::ConnectionLost => io::ErrorKind::BrokenPipe,
            StatusCode::OpUnsupported => io::ErrorKind::Unsupported,
            _ => io::ErrorKind::Other,
        },
        _ => io::ErrorKind::Other,
    };
    let message = match &error {
        Error::Status(status) => status_message(status),
        _ => error.to_string(),
    };
    io::Error::new(kind, format!("{operation} failed: {message}"))
}

fn status_message(status: &Status) -> String {
    let code = status.status_code.to_string();
    let detail = status.error_message.trim();
    let detail = match detail.split_once(':') {
        Some((prefix, rest)) if prefix.trim().eq_ignore_ascii_case(&code) => rest.trim(),
        _ => detail,
    };
    if detail.is_empty() || detail.eq_ignore_ascii_case(&code) {
        code
    } else {
        format!("{code}: {detail}")
    }
}
