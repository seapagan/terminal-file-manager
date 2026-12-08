use super::*;

#[test]
fn type_indicators_keep_file_flags_separate_from_other_entry_kinds() {
    for executable in [false, true] {
        for broken in [false, true] {
            for (kind, expected) in [
                (EntryKind::Directory, "d"),
                (EntryKind::File, if executable { "*" } else { "-" }),
                (EntryKind::Link, if broken { "!" } else { "@" }),
                (EntryKind::Junction, "j"),
                (EntryKind::ReparsePoint, "r"),
                (EntryKind::Socket, "s"),
                (EntryKind::Fifo, "p"),
                (EntryKind::Device, "D"),
                (EntryKind::Unknown, "?"),
            ] {
                assert_eq!(type_indicator(kind, executable, broken), expected);
            }
        }
    }
}

#[test]
fn timestamps_retain_precision_and_out_of_range_metadata_cannot_panic() {
    use std::time::{Duration, UNIX_EPOCH};
    // Windows SystemTime stores FILETIME ticks of 100 ns, before formatting.
    let fractional = if cfg!(windows) { "100" } else { "123" };
    assert_eq!(
        timestamp(Some(UNIX_EPOCH + Duration::new(1, 123))),
        format!("1970-01-01 00:00:01.000000{fractional}")
    );
    assert_eq!(
        timestamp(Some(UNIX_EPOCH + Duration::new(1, 123_456_700))),
        "1970-01-01 00:00:01.123456700"
    );
    assert_eq!(
        timestamp(Some(UNIX_EPOCH - Duration::from_secs(1))),
        "1969-12-31 23:59:59.000000000"
    );
    let extreme = UNIX_EPOCH
        .checked_add(Duration::from_secs(253_402_300_800))
        .unwrap();
    assert_eq!(timestamp(Some(extreme)), "outside supported date range");
}
use crate::ssh::endpoint::Endpoint;

#[test]
fn footer_preserves_the_host_and_port_before_shortcut_and_user() {
    let endpoint = Endpoint::parse("username@build:2222").unwrap();
    assert_eq!(
        ssh_footer(Some(&endpoint), "Ctrl+s", 60),
        " SSH · username@build:2222 · Ctrl+s Manage "
    );
    assert_eq!(
        ssh_footer(Some(&endpoint), "Ctrl+s", 18),
        " SSH · build:2222 "
    );
    assert_eq!(ssh_footer(Some(&endpoint), "Ctrl+s", 10), "build:2222");
    assert_eq!(Endpoint::parse("user@[::1]").unwrap().address(), "[::1]");
    assert_eq!(Endpoint::parse("user@host").unwrap().address(), "host");
}
