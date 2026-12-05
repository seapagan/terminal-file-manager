//! Read-only SFTP requests over the shared channel owner.
use super::{CONNECT_TIMEOUT, Session, Work, has_yielded, sftp_error, timed_out, timeout};
use russh_sftp::{
    client::{Config, RawSftpSession, SftpSession, error::Error, rawsession::Limits},
    extensions,
    protocol::{FileAttributes, FileType, OpenFlags, SftpHandle, SftpString, StatusCode},
};
use std::io;
use tokio::{
    io::DuplexStream,
    sync::oneshot,
    time::{Instant, timeout_at},
};

const MAX_RANGE: usize = 256 * 1024;
// DATA frames carry a length, packet type, request ID and string length.
const DATA_OVERHEAD: u64 = 13;

/// No-follow metadata and optional server-resolved paths.
#[derive(Debug)]
pub struct SftpMetadata {
    pub attributes: FileAttributes,
    pub link_target: Option<SftpString>,
    pub canonical: Option<SftpString>,
}

impl Session {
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
        self.sftp_attributes(path, true).await
    }

    /// Read attributes of the named entry, preserving symbolic links.
    ///
    /// # Errors
    /// Returns an error if LSTAT or the owning channel fails.
    pub async fn lstat_sftp(&self, path: &[u8]) -> io::Result<FileAttributes> {
        self.sftp_attributes(path, false).await
    }

    async fn sftp_attributes(&self, path: &[u8], follow: bool) -> io::Result<FileAttributes> {
        self.with_sftp(Work::Browse, &mut None, async |sftp| {
            attributes(sftp, SftpString::from(path), follow).await
        })
        .await
    }

    /// Read a link's raw target without resolving it.
    ///
    /// # Errors
    /// Returns an error if READLINK or the owning channel fails.
    pub async fn read_link_sftp(&self, path: &[u8]) -> io::Result<SftpString> {
        self.with_sftp(Work::Browse, &mut None, async |sftp| {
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
        self.with_sftp_stream(Work::Browse, &mut cancelled, true, async |stream| {
            range_over_stream(stream, SftpString::from(path), offset, length).await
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
    length: usize,
) -> io::Result<Vec<u8>> {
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
    let chunk = packet_budget.min(limits.read_len.unwrap_or(packet_budget)) as usize;

    let result = timeout(
        CONNECT_TIMEOUT,
        read_range(&sftp, path, offset, length, chunk),
    )
    .await
    .unwrap_or_else(|_| Err(timed_out("SFTP ranged read timed out")));
    let closed = sftp
        .close_session()
        .map_err(|error| sftp_error("SFTP close", error));
    result.and_then(|bytes| closed.map(|()| bytes))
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
    length: usize,
    chunk: usize,
) -> io::Result<Vec<u8>> {
    let before = sftp
        .lstat(path.clone())
        .await
        .map_err(|error| sftp_error("SFTP LSTAT", error))?
        .attrs;
    regular(&before)?;
    let handle = sftp
        .open(path, OpenFlags::READ, FileAttributes::default())
        .await
        .map_err(|error| sftp_error("SFTP open for reading", error))?
        .handle;
    let result = async {
        let opened = sftp
            .fstat(&handle)
            .await
            .map_err(|error| sftp_error("SFTP FSTAT", error))?
            .attrs;
        regular(&opened)?;
        if before.size != opened.size || before.mtime != opened.mtime {
            return Err(io::Error::other("SFTP file changed while it was opened"));
        }
        read_bytes(sftp, &handle, offset, length, chunk).await
    }
    .await;
    let closed = sftp
        .close(handle)
        .await
        .map_err(|error| sftp_error("SFTP file close", error));
    result.and_then(|bytes| closed.map(|_| bytes))
}

async fn read_bytes(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    length: usize,
    chunk: usize,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length);
    while bytes.len() < length {
        let request = (length - bytes.len()).min(chunk);
        let data = match sftp
            .read(handle, offset + bytes.len() as u64, request as u32)
            .await
        {
            Ok(data) => data.data,
            Err(Error::Status(status)) if status.status_code == StatusCode::Eof => break,
            Err(error) => return Err(sftp_error("SFTP read", error)),
        };
        if data.is_empty() {
            break;
        }
        if data.len() > request {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SFTP server returned more data than requested",
            ));
        }
        bytes.extend(data);
    }
    Ok(bytes)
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
