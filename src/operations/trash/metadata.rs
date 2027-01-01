//! Freedesktop Trash information shared by native and SFTP paths.
use std::fmt::Write as _;

pub(in crate::operations) fn trashinfo(path: &[u8], deleted: impl std::fmt::Display) -> String {
    let mut info = String::from("[Trash Info]\nPath=");
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            info.push(char::from(byte));
        } else {
            write!(info, "%{byte:02X}").expect("writing to a String");
        }
    }
    writeln!(info, "\nDeletionDate={deleted}").expect("writing to a String");
    info
}

pub(in crate::operations) fn remote_trashinfo(
    path: &[u8],
    deleted: time::OffsetDateTime,
    offset: time::UtcOffset,
) -> String {
    let local = deleted.to_offset(offset);
    let (hour, minute, second) = local.to_hms();
    trashinfo(
        path,
        format_args!("{}T{hour:02}:{minute:02}:{second:02}", local.date()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_absolute_and_volume_relative_bytes_in_one_path_field() {
        let deleted = "2026-12-13T04:05:06";
        for (path, encoded) in [
            (
                b"/home/u/dir/name %\xff\r\n=".as_slice(),
                "/home/u/dir/name%20%25%FF%0D%0A%3D",
            ),
            (b"dir/.-_~", "dir/.-_~"),
        ] {
            assert_eq!(
                trashinfo(path, deleted),
                format!("[Trash Info]\nPath={encoded}\nDeletionDate=2026-12-13T04:05:06\n")
            );
        }
    }

    #[test]
    fn remote_timestamp_uses_the_discovered_offset_and_crosses_midnight() {
        let instant = time::Date::from_calendar_date(2026, time::Month::December, 13)
            .unwrap()
            .with_hms(23, 10, 5)
            .unwrap()
            .assume_utc();
        let offset = time::UtcOffset::from_hms(5, 30, 0).unwrap();
        assert_eq!(
            remote_trashinfo(b"/test", instant, offset),
            "[Trash Info]\nPath=/test\nDeletionDate=2026-12-14T04:40:05\n"
        );
    }
}

#[cfg(test)]
#[test]
fn remote_receipt_displays_raw_payload_as_an_sftp_location() {
    use crate::{
        operations::{SftpPath, trash::Receipt},
        ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint},
    };

    let endpoint = Endpoint::parse("fixture@offline").unwrap();
    let identity = FilesystemIdentity {
        host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
        authentication: Authentication::Password,
    };
    let path = SftpPath::new(endpoint.clone(), identity.clone(), b"/trash/files/a-\xff").unwrap();
    let info = SftpPath::new(endpoint, identity, b"/trash/info/a-\xff.trashinfo").unwrap();
    let receipt = Receipt::Sftp { path, info };

    assert!(receipt.path().is_none());
    assert_eq!(
        receipt.description(),
        "Recycled; recovery location sftp://fixture@offline:22/trash/files/a-%FF"
    );
}
