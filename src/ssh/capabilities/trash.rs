//! Bounded Linux filesystem discovery for remote Trash.
use super::{Session, Work};
use crate::ssh::{
    channels::{Priority, SessionChannel},
    sftp::{close_channel, interrupted, sftp_error, use_sftp_stream},
};
use russh::ChannelMsg;
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{OpenFlags, StatusCode},
};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};

const BUDGET: Duration = Duration::from_secs(10);
const MAX_MOUNTS: usize = 256 * 1024;
const MAX_STATUS: usize = 16 * 1024;
const COMMAND: &str = r#"
set -eu
export LC_ALL=C
[ "$(uname -s)" = Linux ]
mnt=$(readlink /proc/self/ns/mnt)
user=$(readlink /proc/self/ns/user)
offset=$(date +%z)
printf 'tfm-trash-v1\000%s\000%s\000%s\000%s\000%s\000' "${HOME-}" "${XDG_DATA_HOME-}" "$mnt" "$user" "$offset"
cat /proc/self/status
printf '\000'
cat /proc/self/mountinfo
printf '\000'
"#;

pub(crate) struct Environment {
    pub home: Vec<u8>,
    pub data: Vec<u8>,
    pub offset: time::UtcOffset,
    pub view: View,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct View {
    pub mount_namespace: Vec<u8>,
    pub user_namespace: Vec<u8>,
    pub uid: u32,
    pub mounts: Vec<u8>,
}

impl Session {
    pub(crate) async fn trash_environment(&self, cancel: &AtomicBool) -> io::Result<Environment> {
        let (mut channel, slot) = self.trash_channel(cancel).await?;
        let result = tokio::select! {
            biased;
            () = stopping(cancel) => Err(interrupted()),
            result = timeout(BUDGET, exec(&mut channel)) => result.unwrap_or_else(|_| Err(expired())),
        };
        let closed = close_channel(channel).await;
        if closed.is_err() {
            slot.retain_uncertain_slot();
        }
        result.and_then(|value| closed.map(|()| value))
    }

    pub(crate) async fn trash_read<T>(
        &self,
        cancel: &AtomicBool,
        work: impl AsyncFnOnce(&RawSftpSession) -> io::Result<T>,
    ) -> io::Result<T> {
        let (channel, slot) = self.trash_channel(cancel).await?;
        let (sender, receiver) = oneshot::channel();
        let run = async {
            let mut signal = Some(receiver);
            use_sftp_stream(channel, &mut signal, BUDGET, async |stream| {
                let raw = RawSftpSession::new(stream);
                let result = timeout(BUDGET, async {
                    raw.init()
                        .await
                        .map_err(|error| sftp_error("Trash SFTP initialization", error))?;
                    work(&raw).await
                })
                .await
                .unwrap_or_else(|_| Err(expired()));
                let _ = raw.close_session();
                // Keep a rejected qualification distinct from a failed channel exchange.
                Ok(result)
            })
            .await
        };
        tokio::pin!(run);
        let result = tokio::select! {
            biased;
            () = stopping(cancel) => {
                let _ = sender.send(());
                run.await
            }
            result = &mut run => result,
        };
        if result.as_ref().is_err_and(|error| {
            !matches!(
                error.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::Unsupported
            )
        }) {
            slot.retain_uncertain_slot();
        }
        result?
    }

    async fn trash_channel(
        &self,
        cancel: &AtomicBool,
    ) -> io::Result<(SessionChannel, Arc<super::Slot>)> {
        let open = async {
            let slot = self.capacity.acquire(Work::Browse).await;
            let (channel, slot) = self
                .opens
                .open(&self.handle, Priority::Foreground, Some(slot))
                .await
                .map_err(io::Error::other)?;
            Ok((channel, slot.expect("Trash channel holds its slot")))
        };
        tokio::select! {
            biased;
            () = stopping(cancel) => Err(interrupted()),
            () = self.capacity.wait_for_unconfirmed_release(Work::Browse) => Err(expired()),
            () = self.capacity.wait_for_overdue_measurement() => Err(expired()),
            result = timeout(BUDGET, open) => result.map_err(|_| expired())?,
        }
    }
}

async fn stopping(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(25)).await;
    }
}

async fn exec(channel: &mut SessionChannel) -> io::Result<Environment> {
    channel
        .exec(true, COMMAND)
        .await
        .map_err(io::Error::other)?;
    channel.eof().await.map_err(io::Error::other)?;
    let output = exec_output(channel).await?;
    parse(&output)
}

async fn exec_output(channel: &mut SessionChannel) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut status = None;
    let mut budget = MAX_MOUNTS + MAX_STATUS + 16 * 1024;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Failure => {
                return Err(unavailable("Remote Trash discovery command refused"));
            }
            ChannelMsg::Data { data } => {
                budget = budget.checked_sub(data.len()).ok_or_else(oversized)?;
                output.extend_from_slice(&data);
            }
            ChannelMsg::ExtendedData { data, .. } => {
                budget = budget.checked_sub(data.len()).ok_or_else(oversized)?;
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => {
                return status
                    .filter(|&code| code == 0)
                    .map(|_| output)
                    .ok_or_else(exec_failed);
            }
            _ => {}
        }
    }
    Err(exec_failed())
}

fn exec_failed() -> io::Error {
    unavailable("Remote Trash discovery command did not complete")
}

fn parse(output: &[u8]) -> io::Result<Environment> {
    let fields: Vec<_> = output.splitn(10, |&byte| byte == 0).collect();
    let [
        b"tfm-trash-v1",
        home,
        data,
        mount,
        user,
        offset,
        status,
        mounts,
        b"",
    ] = fields.as_slice()
    else {
        return Err(invalid());
    };
    Ok(Environment {
        home: home.to_vec(),
        data: data.to_vec(),
        offset: utc_offset(offset).ok_or_else(invalid)?,
        view: parse_view(mount, user, status, mounts)?,
    })
}

fn utc_offset(bytes: &[u8]) -> Option<time::UtcOffset> {
    let [sign, h1, h2, m1, m2] = bytes else {
        return None;
    };
    let digits = [h1, h2, m1, m2];
    if !digits.iter().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let sign = match sign {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let pair = |first, last| ((first - b'0') * 10 + (last - b'0')) as i8 * sign;
    let hours = pair(*h1, *h2);
    if hours.unsigned_abs() > 23 {
        return None;
    }
    time::UtcOffset::from_hms(hours, pair(*m1, *m2), 0).ok()
}

pub(crate) async fn read_view(raw: &RawSftpSession) -> io::Result<View> {
    let mount = read_token(raw, "/proc/self/ns/mnt").await?;
    let user = read_token(raw, "/proc/self/ns/user").await?;
    let status = read_proc(raw, "/proc/self/status", MAX_STATUS).await?;
    let mounts = read_proc(raw, "/proc/self/mountinfo", MAX_MOUNTS).await?;
    parse_view(&mount, &user, &status, &mounts)
}

fn parse_view(mount: &[u8], user: &[u8], status: &[u8], mounts: &[u8]) -> io::Result<View> {
    if !namespace(mount, b"mnt:[") || !namespace(user, b"user:[") {
        return Err(invalid());
    }
    if status.len() > MAX_STATUS || mounts.len() > MAX_MOUNTS {
        return Err(oversized());
    }
    let mut ids = status
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"Uid:"))
        .ok_or_else(invalid)?
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let effective = uid(ids.nth(1))?;
    let filesystem = uid(ids.nth(1))?;
    if effective != filesystem || ids.next().is_some() {
        return Err(invalid());
    }
    Ok(View {
        mount_namespace: mount.into(),
        user_namespace: user.into(),
        uid: filesystem,
        mounts: mounts.into(),
    })
}

fn uid(field: Option<&[u8]>) -> io::Result<u32> {
    field
        .and_then(|value| str::from_utf8(value).ok())
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid)
}

fn namespace(token: &[u8], prefix: &[u8]) -> bool {
    token
        .strip_prefix(prefix)
        .and_then(|tail| tail.strip_suffix(b"]"))
        .is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
}

async fn read_token(raw: &RawSftpSession, path: &str) -> io::Result<Vec<u8>> {
    let name = raw
        .readlink(path)
        .await
        .map_err(|error| sftp_error("Trash namespace READLINK", error))?;
    let [entry] = name.files.as_slice() else {
        return Err(invalid());
    };
    Ok(entry.filename.as_bytes().to_vec())
}

async fn read_proc(raw: &RawSftpSession, path: &str, limit: usize) -> io::Result<Vec<u8>> {
    let handle = raw
        .open(path, OpenFlags::READ, Default::default())
        .await
        .map_err(|error| sftp_error("Trash procfs OPEN", error))?
        .handle;
    let result = async {
        let mut bytes = Vec::new();
        loop {
            let requested = (limit + 1 - bytes.len()).min(16 * 1024) as u32;
            match raw
                .read(handle.clone(), bytes.len() as u64, requested)
                .await
            {
                Ok(data) if data.data.is_empty() || data.data.len() > requested as usize => {
                    return Err(invalid());
                }
                Ok(data) => bytes.extend(data.data),
                Err(Error::Status(status)) if status.status_code == StatusCode::Eof => {
                    return Ok(bytes);
                }
                Err(error) => return Err(sftp_error("Trash procfs READ", error)),
            }
            if bytes.len() > limit {
                return Err(oversized());
            }
        }
    }
    .await;
    let closed = raw
        .close(handle)
        .await
        .map_err(|error| sftp_error("Trash procfs CLOSE", error));
    result.and_then(|bytes| closed.map(|_| bytes))
}

fn invalid() -> io::Error {
    unavailable("Invalid Linux Trash namespace evidence")
}
fn oversized() -> io::Error {
    unavailable("Linux Trash namespace evidence exceeded the read limit")
}
fn unavailable(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}
fn expired() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "Linux Trash discovery timed out")
}

#[cfg(test)]
mod tests;
