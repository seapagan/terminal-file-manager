use std::sync::Arc;

use russh::{Channel, ChannelMsg, client};
use tokio::{sync::oneshot, time::timeout};

use super::PROBE_TIMEOUT;
use crate::ssh::sftp::{cancellation, close_channel};

// Only fixed names enter the lookup. Paths come from the remote shell and
// remain quoted data when tested, executed, or written to the NUL-delimited reply.
const COMMAND: &str = r#"
cwd=$(pwd -P && printf .) || exit 1
cwd=${cwd%??}

executable() {
    case $1 in
        /*) candidate=${1%/}/$2 ;;
        *) candidate=${cwd%/}/${1:+$1/}$2 ;;
    esac
    [ -f "$candidate" ] && [ -x "$candidate" ]
}

find_tool() {
    if [ "${PATH+x}" = x ]; then
        directories=$PATH
        while :; do
            executable "${directories%%:*}" "$1" && return 0
            case $directories in
                *:*) directories=${directories#*:} ;;
                *) break ;;
            esac
        done
    fi
    if [ -n "${HOME-}" ] && executable "${HOME%/}/.local/bin" "$1"; then
        return 0
    fi
    cargo_home=${CARGO_HOME:-${HOME:+${HOME%/}/.cargo}}
    [ -n "$cargo_home" ] && executable "${cargo_home%/}/bin" "$1"
}

printf '\ntfm-capabilities-v2\000'
if find_tool zoxide; then
    if "$candidate" --version </dev/null >/dev/null 2>&1; then
        printf 'zoxide-runs\000%s\000' "$candidate"
    else
        printf 'zoxide-failed\000'
    fi
else
    printf 'zoxide-missing\000'
fi
if find_tool trash-put; then printf 'trash-put\000'; fi
if find_tool gio; then printf 'gio\000'; fi
printf 'tfm-end\000'
"#;
const OUTPUT_LIMIT: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exec {
    Checked(Tools),
    Restricted,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tools {
    pub zoxide: Zoxide,
    pub trash_put: bool,
    pub gio: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Zoxide {
    Runs(Arc<[u8]>),
    NotFound,
    Failed,
}

pub(super) async fn probe(
    mut channel: Channel<client::Msg>,
    cancelled: &mut Option<oneshot::Receiver<()>>,
) -> (Exec, bool) {
    let result = tokio::select! {
        biased;
        () = cancellation(cancelled) => (Exec::Unavailable, false),
        result = timeout(PROBE_TIMEOUT, collect(&mut channel)) => result.unwrap_or((Exec::Unavailable, false)),
    };
    let _ = close_channel(channel).await;
    result
}

async fn collect(channel: &mut Channel<client::Msg>) -> (Exec, bool) {
    if channel.exec(true, COMMAND).await.is_err() || channel.eof().await.is_err() {
        return (Exec::Unavailable, false);
    }
    response(channel).await
}

async fn response(channel: &mut Channel<client::Msg>) -> (Exec, bool) {
    let mut output = Vec::new();
    let mut remaining = OUTPUT_LIMIT;
    let mut status = None;
    while let Some(message) = channel.wait().await {
        match message {
            ChannelMsg::Failure => return (Exec::Restricted, true),
            ChannelMsg::Data { data } if consume(&mut remaining, &data) => output.extend(&data),
            ChannelMsg::ExtendedData { data, .. } if consume(&mut remaining, &data) => {}
            ChannelMsg::Data { .. } | ChannelMsg::ExtendedData { .. } => {
                return (Exec::Unavailable, false);
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => {
                return (
                    status
                        .filter(|&code| code == 0)
                        .and_then(|_| parse(&output))
                        .map_or(Exec::Unavailable, Exec::Checked),
                    true,
                );
            }
            _ => {}
        }
    }
    (Exec::Unavailable, false)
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
    let mut fields = output
        .split_inclusive(|&byte| byte == 0)
        .map_while(|field| field.strip_suffix(b"\0"));
    let header = fields.next()?.rsplit(|&byte| byte == b'\n').next()?;
    if header != b"tfm-capabilities-v2" {
        return None;
    }
    let zoxide = parse_zoxide(&mut fields)?;
    let mut fields = fields.peekable();
    let trash_put = fields.next_if_eq(&b"trash-put".as_slice()).is_some();
    let gio = fields.next_if_eq(&b"gio".as_slice()).is_some();
    (fields.next()? == b"tfm-end").then_some(Tools {
        zoxide,
        trash_put,
        gio,
    })
}

fn parse_zoxide<'a>(fields: &mut impl Iterator<Item = &'a [u8]>) -> Option<Zoxide> {
    match fields.next()? {
        b"zoxide-runs" => {
            let path = fields.next()?;
            (path.starts_with(b"/") && path.len() > 1).then(|| Zoxide::Runs(Arc::from(path)))
        }
        b"zoxide-missing" => Some(Zoxide::NotFound),
        b"zoxide-failed" => Some(Zoxide::Failed),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
