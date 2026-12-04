pub(super) mod rules;
#[cfg(test)]
mod tests;

use std::{io, time::Duration};

use russh::{Channel, ChannelMsg, client};
use russh_sftp::{
    client::{SftpSession, error::Error, fs::ReadDir},
    protocol::{FileType, SftpString, Status, StatusCode},
};
use tokio::{
    io::{DuplexStream, copy_bidirectional, duplex},
    sync::oneshot,
};

use super::{
    CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, Session,
    channels::{OpenedSession, Priority, SessionChannel},
    timed_out, timeout,
};

const SFTP_STREAM_BUFFER: usize = 64 * 1024;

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

    async fn list_sftp_path(
        &self,
        target: Target<'_>,
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Option<Directory>> {
        self.with_sftp(&mut cancelled, async |sftp| {
            timeout(CONNECT_TIMEOUT, list_directory(sftp, target))
                .await
                .unwrap_or_else(|_| Err(timed_out("SFTP directory listing timed out")))
        })
        .await
    }

    async fn with_sftp<T>(
        &self,
        cancelled: &mut Option<oneshot::Receiver<()>>,
        work: impl AsyncFnOnce(&SftpSession) -> io::Result<T>,
    ) -> io::Result<T> {
        let (channel, _slot) = tokio::select! {
            biased;
            () = cancellation(cancelled) => return Err(interrupted()),
            opened = timeout(CONNECT_TIMEOUT, self.open_sftp()) => {
                opened.map_err(|_| timed_out("Opening the SSH channel for SFTP timed out"))??
            }
        };
        use_sftp_stream(channel, cancelled, CONNECT_TIMEOUT, async |stream| {
            sftp_over_stream(stream, work).await
        })
        .await
    }
}

pub(super) async fn use_sftp_stream<T>(
    mut channel: SessionChannel,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    budget: Duration,
    work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
) -> io::Result<T> {
    let result = tokio::select! {
        biased;
        () = cancellation(cancelled) => Err(interrupted()),
        result = timeout(budget, request_sftp(&mut channel)) => {
            result.unwrap_or_else(|_| Err(timed_out("SFTP subsystem request timed out")))
        }
    };
    let result = match result {
        Ok(()) => exchange(&mut channel, cancelled, work).await,
        Err(error) => Err(error),
    };
    // Queue CLOSE before releasing the connection or its foreground slot.
    let closed = close_channel(channel).await;
    result.and_then(|value| closed.map(|()| value))
}

async fn exchange<T>(
    channel: &mut Channel<client::Msg>,
    cancelled: &mut Option<oneshot::Receiver<()>>,
    work: impl AsyncFnOnce(DuplexStream) -> io::Result<T>,
) -> io::Result<T> {
    let writer = channel.make_writer();
    let mut channel = tokio::io::join(channel.make_reader(), writer);
    let (stream, mut bridge) = duplex(SFTP_STREAM_BUFFER);
    let forward = async {
        copy_bidirectional(&mut bridge, &mut channel)
            .await
            .map(|_| ())
            .map_err(|error| {
                io::Error::new(error.kind(), format!("SFTP channel I/O failed: {error}"))
            })
    };
    let operation = work(stream);
    tokio::pin!(forward, operation);
    let finish = async {
        let (operation, closed) = tokio::select! {
            result = &mut operation => {
                let closed = timeout(DISCONNECT_TIMEOUT, &mut forward)
                    .await
                    .unwrap_or_else(|_| Err(timed_out("SFTP channel closure timed out")));
                (result, closed)
            }
            closed = &mut forward => (operation.await, closed),
        };
        operation.and_then(|operation| closed.map(|()| operation))
    };
    tokio::select! {
        biased;
        () = cancellation(cancelled) => Err(interrupted()),
        result = finish => result,
    }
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
    async fn open_sftp(&self) -> io::Result<OpenedSession> {
        let policy = self.capacity.policy.read().await;
        let slot = if *policy {
            Some(
                self.capacity
                    .foreground
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("SFTP slots"),
            )
        } else {
            None
        };
        self.opens
            .open(&self.handle, Priority::Foreground, slot)
            .await
            .map_err(|error| {
                io::Error::other(format!("Could not open SSH channel for SFTP: {error}"))
            })
    }
}

pub(super) async fn cancellation(signal: &mut Option<oneshot::Receiver<()>>) {
    if let Some(signal) = signal {
        let _ = signal.await;
    } else {
        std::future::pending().await
    }
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "SFTP request was superseded")
}

async fn request_sftp(channel: &mut Channel<client::Msg>) -> io::Result<()> {
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| io::Error::other(format!("Could not request SFTP: {error}")))?;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Success => return Ok(()),
            ChannelMsg::Failure => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "SSH server refused the SFTP subsystem",
                ));
            }
            ChannelMsg::Close | ChannelMsg::Eof => break,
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

pub(super) fn sftp_error(operation: &str, error: Error) -> io::Error {
    let kind = match &error {
        Error::Timeout => io::ErrorKind::TimedOut,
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
