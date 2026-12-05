use std::io;

use russh_sftp::{client::RawSftpSession, extensions, protocol::Version};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout_at},
};

use super::PROBE_TIMEOUT;
use crate::ssh::{
    channels::SessionChannel,
    sftp::{sftp_error, use_sftp_stream},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Protocol {
    pub version: u32,
    pub copy: bool,
    pub atomic_replace: bool,
    pub hardlink: bool,
    pub fsync: bool,
    pub statvfs: bool,
    pub read_limit: Option<u64>,
    pub metadata: Option<Metadata>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Metadata {
    pub size: bool,
    pub ownership: bool,
    pub mode: bool,
    pub times: bool,
}

impl From<Version> for Protocol {
    fn from(version: Version) -> Self {
        let advertised = |name: &str, revision: &str| {
            version.extensions.get(name).is_some_and(|v| v == revision)
        };
        Self {
            version: version.version,
            copy: advertised("copy-data", "1"),
            atomic_replace: advertised(extensions::POSIX_RENAME, "1"),
            hardlink: advertised(extensions::HARDLINK, "1"),
            fsync: advertised(extensions::FSYNC, "1"),
            statvfs: advertised(extensions::STATVFS, "2"),
            read_limit: None,
            metadata: None,
        }
    }
}

pub(super) async fn probe(
    channel: SessionChannel,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> io::Result<Protocol> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    use_sftp_stream(channel, cancelled, PROBE_TIMEOUT, async |stream| {
        let sftp = RawSftpSession::new(stream);
        sftp.set_timeout(PROBE_TIMEOUT.as_secs());
        let result = inspect(&sftp, deadline).await;
        let _ = sftp.close_session();
        result
    })
    .await
}

async fn inspect(sftp: &RawSftpSession, deadline: Instant) -> io::Result<Protocol> {
    let version = timeout_at(deadline, sftp.init())
        .await
        .map_err(|_| crate::ssh::timed_out("SFTP capability negotiation timed out"))?
        .map_err(|error| sftp_error("SFTP capability negotiation", error))?;
    let has_limits = version
        .extensions
        .get(extensions::LIMITS)
        .is_some_and(|v| v == "1");
    let mut protocol = Protocol::from(version);
    // Keep the announcement even if optional requests are refused or stall.
    let _ = timeout_at(deadline, async {
        if let Ok(attributes) = sftp.stat(".").await {
            protocol.metadata = Some(Metadata {
                size: attributes.attrs.size.is_some(),
                ownership: attributes.attrs.uid.zip(attributes.attrs.gid).is_some(),
                mode: attributes.attrs.permissions.is_some(),
                times: attributes.attrs.atime.zip(attributes.attrs.mtime).is_some(),
            });
        }
        if has_limits && let Ok(limits) = sftp.limits().await {
            protocol.read_limit = Some(limits.max_read_len).filter(|&limit| limit > 0);
        }
    })
    .await;
    Ok(protocol)
}
