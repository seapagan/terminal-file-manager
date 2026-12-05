//! Read-only SFTP requests over the shared channel owner.
use super::{CONNECT_TIMEOUT, Session, Work, has_yielded, sftp_error, timed_out, timeout};
use russh_sftp::{
    client::SftpSession,
    protocol::{FileAttributes, FileType, SftpString},
};
use std::io;
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::oneshot,
    time::{Instant, timeout_at},
};

const MAX_RANGE: usize = 256 * 1024;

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
        self.with_sftp(Work::Browse, &mut cancelled, async |sftp| {
            timeout(
                CONNECT_TIMEOUT,
                read_range(sftp, SftpString::from(path), offset, length),
            )
            .await
            .map_err(|_| timed_out("SFTP ranged read timed out"))?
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

async fn read_range(
    sftp: &SftpSession,
    path: SftpString,
    offset: u64,
    length: usize,
) -> io::Result<Vec<u8>> {
    let before = attributes(sftp, path.clone(), false).await?;
    regular(&before)?;
    let mut file = sftp
        .open(path)
        .await
        .map_err(|e| sftp_error("SFTP open for reading", e))?;
    let result = async {
        let opened = file
            .metadata()
            .await
            .map_err(|e| sftp_error("SFTP FSTAT", e))?;
        regular(&opened)?;
        if before.size != opened.size || before.mtime != opened.mtime {
            return Err(io::Error::other("SFTP file changed while it was opened"));
        }
        file.seek(io::SeekFrom::Start(offset)).await?;
        let mut bytes = Vec::with_capacity(length);
        (&mut file)
            .take(length as u64)
            .read_to_end(&mut bytes)
            .await?;
        Ok(bytes)
    }
    .await;
    let closed = file.close().await;
    result.and_then(|bytes| closed.map(|()| bytes))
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
