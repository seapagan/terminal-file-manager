use super::*;

const FRAME: &[u8] = b"tfm-trash-v1\0/home/raw-\xff\0\0mnt:[12]\0user:[34]\0-0030\0Uid:\t1000\t1000\t1000\t1000\n\0mounts\n\0";

#[test]
fn trash_discovery_frame_preserves_home_bytes_and_rejects_extra_output() {
    let report = parse(FRAME).unwrap();
    assert_eq!(report.home, b"/home/raw-\xff");
    assert!(report.data.is_empty());
    assert_eq!(report.offset.whole_seconds(), -1800);
    assert_eq!(report.view.uid, 1000);
    assert_eq!(report.view.mounts, b"mounts\n");

    assert!(parse(&FRAME[..FRAME.len() - 1]).is_err());
    let noisy = [FRAME, b"unexpected output"].concat();
    assert!(parse(&noisy).is_err());
}

#[test]
fn trash_discovery_accepts_only_valid_signed_offsets() {
    assert_eq!(utc_offset(b"+0545").unwrap().whole_seconds(), 20_700);
    assert_eq!(utc_offset(b"-0330").unwrap().whole_seconds(), -12_600);
    for invalid in [b"0530".as_slice(), b"+2400", b"+0560", b"+a500", b"!0530"] {
        assert!(utc_offset(invalid).is_none());
    }
}

#[test]
fn trash_discovery_requires_filesystem_uid_to_match_the_effective_uid() {
    let status = b"Uid:\t1000\t1000\t1000\t1001\n";
    assert!(parse_view(b"mnt:[12]", b"user:[34]", status, b"mounts\n").is_err());
}

#[test]
fn trash_discovery_rejects_invalid_namespace_and_oversized_evidence() {
    let status = b"Uid:\t1000\t1000\t1000\t1000\n";
    let invalid = parse_view(b"mnt:[bad]", b"user:[34]", status, b"mounts\n");
    assert!(matches!(invalid, Err(error) if error.kind() == io::ErrorKind::Unsupported));
    let mounts = vec![b'x'; MAX_MOUNTS + 1];
    let large = parse_view(b"mnt:[12]", b"user:[34]", status, &mounts);
    assert!(matches!(large, Err(error) if error.to_string().contains("read limit")));
}
