use russh::{Channel, ChannelMsg, client};
use tokio::{sync::oneshot, time::timeout};

use super::PROBE_TIMEOUT;
use crate::ssh::sftp::{cancellation, close_channel};

// No account, path, or configuration data goes into this command. A framed
// result distinguishes a successful check from a forced command or a login banner.
const COMMAND: &str = "printf 'tfm-capabilities-v1\\n'; \
    if command -v zoxide >/dev/null 2>&1; then \
    if zoxide --version >/dev/null 2>&1; then printf 'zoxide-runs\\n'; \
    else printf 'zoxide-failed\\n'; fi; else printf 'zoxide-missing\\n'; fi; \
    if command -v trash-put >/dev/null 2>&1; then printf 'trash-put\\n'; fi; \
    if command -v gio >/dev/null 2>&1; then printf 'gio\\n'; fi; \
    printf 'tfm-end\\n'";
const OUTPUT_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exec {
    Checked(Tools),
    Restricted,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tools {
    pub zoxide: Zoxide,
    pub trash_put: bool,
    pub gio: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Zoxide {
    Runs,
    Missing,
    Failed,
}

pub(super) async fn probe(
    mut channel: Channel<client::Msg>,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> Exec {
    let result = tokio::select! {
        biased;
        () = cancellation(cancelled) => Exec::Unavailable,
        result = timeout(PROBE_TIMEOUT, collect(&mut channel)) => result.unwrap_or(Exec::Unavailable),
    };
    let _ = close_channel(channel).await;
    result
}

async fn collect(channel: &mut Channel<client::Msg>) -> Exec {
    if channel.exec(true, COMMAND).await.is_err() {
        return Exec::Unavailable;
    }
    response(channel).await
}

async fn response(channel: &mut Channel<client::Msg>) -> Exec {
    let mut output = Vec::new();
    let mut remaining = OUTPUT_LIMIT;
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Failure => return Exec::Restricted,
            ChannelMsg::Data { data } if consume(&mut remaining, &data) => output.extend(&data),
            ChannelMsg::ExtendedData { data, .. } if consume(&mut remaining, &data) => {}
            ChannelMsg::Data { .. } | ChannelMsg::ExtendedData { .. } => return Exec::Unavailable,
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    status
        .filter(|&code| code == 0)
        .and_then(|_| parse(&output))
        .map_or(Exec::Unavailable, Exec::Checked)
}

fn consume(remaining: &mut usize, data: &[u8]) -> bool {
    if let Some(left) = remaining.checked_sub(data.len()) {
        *remaining = left;
        true
    } else {
        false
    }
}

fn parse(output: &[u8]) -> Option<Tools> {
    let lines = std::str::from_utf8(output).ok()?;
    let mut lines = lines.lines();
    let mut fields = lines
        .find(|&line| line == "tfm-capabilities-v1")
        .map(|_| lines)?;
    let zoxide = match fields.next()? {
        "zoxide-runs" => Zoxide::Runs,
        "zoxide-missing" => Zoxide::Missing,
        "zoxide-failed" => Zoxide::Failed,
        _ => return None,
    };
    let mut fields = fields.peekable();
    let trash_put = fields.next_if_eq(&"trash-put").is_some();
    let gio = fields.next_if_eq(&"gio").is_some();
    (fields.next()? == "tfm-end").then_some(Tools {
        zoxide,
        trash_put,
        gio,
    })
}
