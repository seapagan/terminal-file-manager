//! Read-only SFTP requests over the shared channel owner.
use super::{CONNECT_TIMEOUT, Session, Work, has_yielded, payload, sftp_error, timed_out, timeout};
use russh_sftp::{
    client::{Config, RawSftpSession, SftpSession, error::Error, rawsession::Limits},
    extensions,
    protocol::{FileAttributes, FileType, OpenFlags, SftpHandle, SftpString},
};
use std::{io, sync::atomic::AtomicBool};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt, DuplexStream},
    sync::oneshot,
    time::{Instant, timeout_at},
};

const MAX_RANGE: usize = 256 * 1024;
// One download reply is framed and decoded while the receive bridge can hold data.
// Two 216 KiB payload copies, the 64 KiB bridge and 8 KiB forwarding buffer fit.
const DOWNLOAD_CHUNK: usize = 216 * 1024;
// DATA frames carry a length, packet type, request ID and string length.
const DATA_OVERHEAD: u64 = 13;

pub(crate) struct SftpDownloadScope<'a> {
    sftp: &'a RawSftpSession,
    chunk: usize,
}

impl SftpDownloadScope<'_> {
    pub(crate) async fn lstat(&self, path: &[u8]) -> io::Result<FileAttributes> {
        Ok(
            read_request("SFTP LSTAT", self.sftp.lstat(SftpString::from(path)))
                .await?
                .attrs,
        )
    }

    pub(crate) async fn read(
        &self,
        path: &[u8],
        size: u64,
        sink: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<()> {
        let count = read_range(
            self.sftp,
            SftpString::from(path),
            0,
            size,
            self.chunk,
            true,
            sink,
        )
        .await?;
        if count != size {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "SFTP source became shorter",
            ));
        }
        Ok(())
    }
}

/// No-follow metadata and optional server-resolved paths.
#[derive(Debug)]
pub struct SftpMetadata {
    pub attributes: FileAttributes,
    pub link_target: Option<SftpString>,
    pub canonical: Option<SftpString>,
}

impl Session {
    pub(crate) async fn with_sftp_download<T>(
        &self,
        mut cancelled: Option<oneshot::Receiver<()>>,
        work: impl for<'a> AsyncFnOnce(SftpDownloadScope<'a>) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_sftp_stream(Work::Bulk, &mut cancelled, async |stream| {
            let (sftp, chunk) = raw_download(stream).await?;
            let result = work(SftpDownloadScope { sftp: &sftp, chunk }).await;
            let closed = sftp
                .close_session()
                .map_err(|error| sftp_error("SFTP close", error));
            result.and_then(|value| closed.map(|()| value))
        })
        .await
    }

    /// Inspect a remote entry without following its final component for attributes.
    ///
    /// # Errors
    /// Returns a transport, cancellation or LSTAT error. Unavailable auxiliary
    /// paths are represented by `None`.
    pub async fn inspect_sftp(
        &self,
        path: &[u8],
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpMetadata> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            let result = self
                .with_sftp(Work::Ignore, &mut cancelled, async |sftp| {
                    timeout_at(deadline, inspect(sftp, SftpString::from(path)))
                        .await
                        .map_err(|_| timed_out("SFTP metadata inspection timed out"))?
                })
                .await;
            if !has_yielded(&result) || Instant::now() >= deadline {
                return result;
            }
        }
    }

    /// Read server attributes with normal STAT link-following semantics.
    ///
    /// # Errors
    /// Returns an error if STAT or the owning channel fails.
    pub async fn stat_sftp(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.sftp_attributes(path, true, None).await
    }

    /// Read attributes of the named entry, preserving symbolic links.
    ///
    /// # Errors
    /// Returns an error if LSTAT or the owning channel fails.
    pub async fn lstat_sftp(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.lstat_sftp_cancelled(path, None).await
    }

    pub(crate) async fn lstat_sftp_cancelled(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes> {
        self.sftp_attributes(path, false, cancelled).await
    }

    async fn sftp_attributes(
        &self,
        path: &[u8],
        follow: bool,
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<FileAttributes> {
        self.with_sftp_browse(cancelled, async |sftp| {
            attributes(sftp, SftpString::from(path), follow).await
        })
        .await
    }

    pub(crate) async fn check_sftp_directories(
        &self,
        paths: &[&[u8]],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.with_sftp_browse(cancelled, async |sftp| {
            for path in paths {
                let attributes = sftp
                    .symlink_metadata(SftpString::from(*path))
                    .await
                    .map_err(|error| sftp_error("SFTP LSTAT", error))?;
                if attributes.file_type() != FileType::Dir {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Remote transfer ancestor is no longer a directory",
                    ));
                }
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn lstat_sftp_group(
        &self,
        paths: &[&[u8]],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Vec<io::Result<FileAttributes>>> {
        use io::ErrorKind::{BrokenPipe, TimedOut};

        self.with_sftp_browse(cancelled, async |sftp| {
            let mut results = Vec::with_capacity(paths.len());
            // Keep the original aggregate deadline for small alias checks. Long
            // claim groups renew it only after a full request window completes.
            let large = paths.len() > 2 * payload::WINDOW;
            let mut deadline = Instant::now() + CONNECT_TIMEOUT;
            for window in paths.chunks(payload::WINDOW) {
                let [a, b, c, d] = std::array::from_fn(|index| async move {
                    let path = window.get(index)?;
                    Some(attributes(sftp, SftpString::from(*path), false).await)
                });
                let (a, b, c, d) = timeout_at(deadline, async { tokio::join!(a, b, c, d) })
                    .await
                    .map_err(|_| timed_out("SFTP alias attribute comparison timed out"))?;
                for result in [a, b, c, d].into_iter().flatten() {
                    match result {
                        Err(error) if large && matches!(error.kind(), TimedOut | BrokenPipe) => {
                            return Err(error);
                        }
                        other => results.push(other),
                    }
                }
                if large {
                    deadline = Instant::now() + CONNECT_TIMEOUT;
                }
            }
            Ok(results)
        })
        .await
    }

    pub(crate) async fn vacant_sftp_copy_name(
        &self,
        parent: &[u8],
        candidates: impl Iterator<Item = Vec<u8>>,
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Option<Vec<u8>>> {
        self.with_sftp(Work::Browse, &mut cancelled, async |sftp| {
            for name in candidates {
                let mut path = parent.to_vec();
                if path != b"/" {
                    path.push(b'/');
                }
                path.extend_from_slice(&name);
                match sftp.symlink_metadata(SftpString::from(path)).await {
                    Ok(_) => {}
                    Err(error) => {
                        let error = sftp_error("SFTP LSTAT", error);
                        if error.kind() == io::ErrorKind::NotFound {
                            return Ok(Some(name));
                        }
                        return Err(error);
                    }
                }
            }
            Ok(None)
        })
        .await
    }

    /// Read a link's raw target without resolving it.
    ///
    /// # Errors
    /// Returns an error if READLINK or the owning channel fails.
    pub async fn read_link_sftp(&self, path: &[u8]) -> io::Result<SftpString> {
        self.read_link_sftp_cancelled(path, None).await
    }

    pub(crate) async fn read_link_sftp_cancelled(
        &self,
        path: &[u8],
        cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<SftpString> {
        self.with_sftp_browse(cancelled, async |sftp| {
            sftp.read_link(SftpString::from(path))
                .await
                .map_err(|error| sftp_error("SFTP READLINK", error))
        })
        .await
    }

    /// Read up to 256 KiB from an explicit regular-file offset, stopping at EOF.
    ///
    /// Checks the path and open handle for regular-file metadata. SFTP v3
    /// cannot atomically open without following the last path component.
    ///
    /// # Errors
    /// Returns an error for invalid bounds, unverifiable or changed metadata,
    /// or unsuccessful read and close requests.
    pub async fn read_sftp_range(
        &self,
        path: &[u8],
        offset: u64,
        length: usize,
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<Vec<u8>> {
        if length > MAX_RANGE || offset.checked_add(length as u64).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid SFTP read range",
            ));
        }
        let mut bytes = Vec::with_capacity(length);
        self.with_sftp_stream(Work::Browse, &mut cancelled, async |stream| {
            timeout(
                CONNECT_TIMEOUT,
                range_over_stream(
                    stream,
                    SftpString::from(path),
                    offset,
                    length as u64,
                    false,
                    &mut bytes,
                ),
            )
            .await
            .map_err(|_| timed_out("SFTP ranged read timed out"))?
        })
        .await?;
        Ok(bytes)
    }

    /// Stream an approved regular file into a caller-owned sink.
    ///
    /// The sink can contain a partial copy after an error and must remain private
    /// until the caller verifies and commits it.
    ///
    /// # Errors
    /// Reports changed source evidence, transport or sink failures, and short reads.
    pub async fn read_sftp_into(
        &self,
        path: &[u8],
        size: u64,
        sink: &mut (impl AsyncWrite + Unpin),
        mut cancelled: Option<oneshot::Receiver<()>>,
    ) -> io::Result<()> {
        self.with_sftp_stream(Work::Bulk, &mut cancelled, async |stream| {
            let count =
                range_over_stream(stream, SftpString::from(path), 0, size, true, sink).await?;
            if count != size {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "SFTP source became shorter",
                ));
            }
            Ok(())
        })
        .await
    }
}

async fn inspect(sftp: &SftpSession, path: SftpString) -> io::Result<SftpMetadata> {
    let attributes = attributes(sftp, path.clone(), false).await?;
    let link_target = if attributes.file_type() == FileType::Symlink {
        sftp.read_link(path.clone()).await.ok()
    } else {
        None
    };
    let canonical = sftp.canonicalize(path).await.ok();
    Ok(SftpMetadata {
        attributes,
        link_target,
        canonical,
    })
}

async fn attributes(
    sftp: &SftpSession,
    path: SftpString,
    follow: bool,
) -> io::Result<FileAttributes> {
    if follow {
        sftp.metadata(path)
            .await
            .map_err(|error| sftp_error("SFTP STAT", error))
    } else {
        sftp.symlink_metadata(path)
            .await
            .map_err(|error| sftp_error("SFTP LSTAT", error))
    }
}

async fn range_over_stream(
    stream: DuplexStream,
    path: SftpString,
    offset: u64,
    length: u64,
    complete: bool,
    sink: &mut (impl AsyncWrite + Unpin),
) -> io::Result<u64> {
    let (sftp, chunk) = raw_download(stream).await?;

    let result = read_range(&sftp, path, offset, length, chunk, complete, sink).await;
    let closed = sftp
        .close_session()
        .map_err(|error| sftp_error("SFTP close", error));
    result.and_then(|bytes| closed.map(|()| bytes))
}

async fn raw_download(stream: DuplexStream) -> io::Result<(RawSftpSession, usize)> {
    let config = Config::default();
    let packet_len = u64::from(config.max_packet_len);
    let mut sftp = RawSftpSession::new_with_config(stream, config);
    let limits = timeout(CONNECT_TIMEOUT, range_limits(&sftp))
        .await
        .map_err(|_| timed_out("SFTP initialization timed out"))??;
    sftp.set_limits(limits);
    let packet_budget = packet_len
        .min(limits.packet_len.unwrap_or(packet_len))
        .saturating_sub(DATA_OVERHEAD)
        .max(1);
    let chunk = packet_budget
        .min(limits.read_len.unwrap_or(packet_budget))
        .min(DOWNLOAD_CHUNK as u64) as usize;
    Ok((sftp, chunk))
}

async fn range_limits(sftp: &RawSftpSession) -> io::Result<Limits> {
    let version = sftp
        .init()
        .await
        .map_err(|error| sftp_error("SFTP initialization", error))?;
    if version
        .extensions
        .get(extensions::LIMITS)
        .is_some_and(|v| v == "1")
    {
        return sftp
            .limits()
            .await
            .map(Limits::from)
            .map_err(|error| sftp_error("SFTP limits", error));
    }
    Ok(Limits::default())
}

async fn read_range(
    sftp: &RawSftpSession,
    path: SftpString,
    offset: u64,
    length: u64,
    chunk: usize,
    complete: bool,
    sink: &mut (impl AsyncWrite + Unpin),
) -> io::Result<u64> {
    let before = read_request("SFTP LSTAT", sftp.lstat(path.clone()))
        .await?
        .attrs;
    regular(&before)?;
    if complete && before.size != Some(length) {
        return Err(io::Error::other("SFTP source size differs from approval"));
    }
    let handle = read_request(
        "SFTP open for reading",
        sftp.open(path.clone(), OpenFlags::READ, FileAttributes::default()),
    )
    .await?
    .handle;
    let result = async {
        check_open_file(sftp, &handle, &before).await?;
        let count = read_bytes(sftp, &handle, offset, length, chunk, sink).await?;
        if complete {
            check_read_end(sftp, &handle, path, &before).await?;
        }
        Ok(count)
    }
    .await;
    let closed = read_request("SFTP file close", sftp.close(handle)).await;
    result.and_then(|bytes| closed.map(|_| bytes))
}

async fn check_read_end(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    path: SftpString,
    before: &FileAttributes,
) -> io::Result<()> {
    check_open_file(sftp, handle, before).await?;
    let after = read_request("SFTP LSTAT", sftp.lstat(path)).await?.attrs;
    check_file_stamp(before, &after)
}

async fn check_open_file(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    before: &FileAttributes,
) -> io::Result<()> {
    let opened = read_request("SFTP FSTAT", sftp.fstat(handle)).await?.attrs;
    check_file_stamp(before, &opened)
}

fn check_file_stamp(before: &FileAttributes, actual: &FileAttributes) -> io::Result<()> {
    regular(actual)?;
    if before.size != actual.size || before.mtime != actual.mtime {
        return Err(io::Error::other("SFTP file changed while it was opened"));
    }
    Ok(())
}

async fn read_request<T>(
    operation: &'static str,
    request: impl Future<Output = Result<T, Error>>,
) -> io::Result<T> {
    timeout(CONNECT_TIMEOUT, request)
        .await
        .map_err(|_| timed_out(operation))?
        .map_err(|error| sftp_error(operation, error))
}

async fn read_bytes(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    length: u64,
    chunk: usize,
    sink: &mut (impl AsyncWrite + Unpin),
) -> io::Result<u64> {
    let mut written = 0;
    while written < length {
        let request = (length - written).min(chunk as u64) as usize;
        let data = payload::read_data(sftp, handle, offset + written, request).await?;
        if data.is_empty() {
            break;
        }
        sink.write_all(&data).await?;
        written += data.len() as u64;
    }
    Ok(written)
}

fn regular(attributes: &FileAttributes) -> io::Result<()> {
    if attributes.file_type() == FileType::File {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "SFTP path is not a verified regular file",
        ))
    }
}

pub(super) async fn exact_file_bytes(
    sftp: &RawSftpSession,
    path: &SftpString,
    expected: &[u8],
    limits: Limits,
) -> io::Result<()> {
    let size = expected.len() as u64;
    let chunk = verification_chunk(limits, size)?;
    let mut bytes = Vec::with_capacity(expected.len());
    read_range(sftp, path.clone(), 0, size, chunk, true, &mut bytes).await?;
    if bytes != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SFTP Trash metadata reread differs from the written bytes",
        ));
    }
    Ok(())
}

fn verification_chunk(limits: Limits, size: u64) -> io::Result<usize> {
    let chunk = payload::read_chunk(limits);
    if chunk == 0 && size != 0 {
        return Err(io::Error::other(
            "SFTP packet limit leaves no room for verification read",
        ));
    }
    Ok(chunk)
}

pub(super) async fn stage_digest(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    size: u64,
    limits: Limits,
    stopping: &AtomicBool,
) -> io::Result<sha2::digest::Output<sha2::Sha256>> {
    use sha2::Digest;
    let chunk = verification_chunk(limits, size)?;
    let mut digest = sha2::Sha256::new();
    let mut offset = 0;
    while offset < size {
        let lengths = payload::lengths(size - offset, chunk);
        for bytes in payload::read_window(sftp, handle, offset, lengths, Some(stopping)).await? {
            digest.update(&bytes);
            offset += bytes.len() as u64;
        }
    }
    Ok(digest.finalize())
}
