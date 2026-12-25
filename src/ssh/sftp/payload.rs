use super::{CONNECT_TIMEOUT, sftp_error, timed_out, timeout};
use russh_sftp::{
    client::{Config, RawSftpSession, rawsession::Limits},
    protocol::SftpHandle,
};
use std::{io, sync::atomic::AtomicBool};

pub(super) const WINDOW: usize = 4;
// Four chunks, both 64 KiB bridge directions and two transient chunk copies.
pub(super) const CHUNK: usize = 64 * 1024;
pub(super) const FALLBACK_CHUNK: usize = 16 * 1024;

pub(super) fn read_chunk(limits: Limits) -> usize {
    // DATA length, type, request ID and string length.
    let client_packet = u64::from(Config::default().max_packet_len);
    limits
        .packet_len
        .unwrap_or(client_packet)
        .min(client_packet)
        .saturating_sub(13)
        .min(limits.read_len.unwrap_or(FALLBACK_CHUNK as u64))
        .min(CHUNK as u64) as usize
}

pub(super) fn lengths(remaining: u64, chunk: usize) -> [usize; WINDOW] {
    let mut left = remaining;
    std::array::from_fn(|_| {
        let count = left.min(chunk as u64);
        left -= count;
        count as usize
    })
}

pub(super) async fn read_window(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    mut offset: u64,
    lengths: [usize; WINDOW],
    stopping: Option<&AtomicBool>,
) -> io::Result<[Vec<u8>; WINDOW]> {
    let [a, b, c, d] = lengths.map(|length| {
        let at = offset;
        offset += length as u64;
        read_exact(sftp, handle, at, length, stopping)
    });
    let (a, b, c, d) = tokio::join!(biased; a, b, c, d);
    Ok([a?, b?, c?, d?])
}

async fn read_exact(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    length: usize,
    stopping: Option<&AtomicBool>,
) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    while data.len() < length {
        if let Some(stopping) = stopping {
            crate::fs::check_cancelled(stopping)?;
        }
        let remaining = length - data.len();
        let block = read_data(sftp, handle, offset + data.len() as u64, remaining).await?;
        if block.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "SFTP payload ended before its approved size",
            ));
        }
        if block.len() == length {
            return Ok(block);
        }
        if data.is_empty() {
            data.reserve_exact(length);
        }
        data.extend_from_slice(&block);
    }
    Ok(data)
}

pub(super) async fn read_data(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    count: usize,
) -> io::Result<Vec<u8>> {
    use russh_sftp::{client::error::Error, protocol::StatusCode};

    let reply = timeout(CONNECT_TIMEOUT, sftp.read(handle, offset, count as u32))
        .await
        .map_err(|_| timed_out("SFTP payload read"))?;
    match reply {
        Ok(data) if data.data.len() > count => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SFTP server returned more data than requested",
        )),
        Ok(data) => Ok(data.data),
        Err(Error::Status(status)) if status.status_code == StatusCode::Eof => Ok(Vec::new()),
        Err(error) => Err(sftp_error("SFTP payload read", error)),
    }
}
