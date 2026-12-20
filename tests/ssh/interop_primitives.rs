use super::*;
use terminal_file_manager::ssh::{SftpCommit, SftpMutation};
use tokio::io::AsyncReadExt as _;

#[tokio::test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn read_primitives() {
    let ssh = Fixture::from_env().key_login().await;
    inspect_and_read(&ssh).await;
    ssh.disconnect().await.unwrap();
}

#[tokio::test]
#[ignore = "requires an independently provisioned writable SSH fixture; use a tests/fixtures/ssh launcher"]
async fn staging_primitives() {
    let ssh = Fixture::from_env().key_login().await;
    if let Ok(marker) = env::var("TFM_SSH_INTEROP_WRITABLE_MARKER") {
        assert_writable_root(&ssh, &marker).await;
    }
    let (home, _) = ssh.list_sftp(None).await.unwrap();
    let root = [
        home.as_bytes()
            .strip_suffix(b"/")
            .unwrap_or(home.as_bytes()),
        b"/suite/staging/",
    ]
    .concat();
    let leaf = if enabled("RAW_NAME") {
        b"incoming-\xff".as_slice()
    } else {
        "incoming-界".as_bytes()
    };
    let path = [root.as_slice(), leaf].concat();
    let bytes = b"verified stage";
    let (stage, browse) = tokio::join!(
        ssh.stage_sftp(&path, bytes, None),
        ssh.list_sftp(Some(b"suite/child")),
    );
    let stage = stage.expect("fixture staging creation");
    assert!(
        browse
            .unwrap()
            .1
            .any(|row| row.file_name().as_bytes() == b"child-marker")
    );
    assert!(matches!(
        ssh.stage_sftp(&path, b"clobber", None).await,
        Err(SftpMutation::Failed(_))
    ));
    let finished = [root.as_slice(), b"published"].concat();
    check_publish(&ssh, stage, &path, &finished, bytes).await;
    check_replace(&ssh, &finished).await;
    if env::var("TFM_SSH_INTEROP_SFTPGO").as_deref() == Ok("1") {
        check_collision(&ssh, &root).await;
    }
    ssh.disconnect().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable writable native SSH fixture"]
async fn native_stream_measurement() {
    const SIZE: u64 = 16 * 1024 * 1024;
    let ssh = Fixture::from_env().key_login().await;
    let marker =
        env::var("TFM_SSH_INTEROP_WRITABLE_MARKER").expect("use the writable native launcher");
    assert_writable_root(&ssh, &marker).await;
    let (home, _) = ssh.list_sftp(None).await.unwrap();
    let path = [
        home.as_bytes()
            .strip_suffix(b"/")
            .unwrap_or(home.as_bytes()),
        b"/suite/staging/measured-stream",
    ]
    .concat();
    let started = std::time::Instant::now();
    let stage = ssh.stage_sftp_destination(
        &path,
        tokio::io::repeat(0x5a).take(SIZE),
        SIZE,
        terminal_file_manager::ssh::SftpStageOptions {
            checksum: true,
            ..Default::default()
        },
        None,
    );
    let browse = measure_fixture_listing(&ssh);
    let (stage, browse) = tokio::join!(stage, browse);
    let stage = stage.unwrap();
    assert!(stage.verification().checksum_verified);
    stage
        .commit(&path, SftpCommit::Publish, None)
        .await
        .unwrap();
    let upload = started.elapsed();
    let started = std::time::Instant::now();
    ssh.read_sftp_into(&path, SIZE, &mut tokio::io::sink(), None)
        .await
        .unwrap();
    println!(
        "Native SSH stream: {SIZE} bytes, upload and verify {upload:?}, download {:?}, concurrent listing {browse:?}",
        started.elapsed()
    );
    ssh.disconnect().await.unwrap();
}

async fn measure_fixture_listing(ssh: &Session) -> std::time::Duration {
    let started = std::time::Instant::now();
    let (_, rows) = ssh.list_sftp(Some(b"suite/child")).await.unwrap();
    assert!(
        rows.into_iter()
            .any(|row| row.file_name().as_bytes() == b"child-marker")
    );
    started.elapsed()
}

async fn assert_writable_root(ssh: &Session, marker: &str) {
    assert_eq!(
        ssh.read_sftp_range(b"suite/staging/writable-marker", 0, marker.len(), None)
            .await
            .unwrap(),
        marker.as_bytes(),
        "SFTP working directory does not match the disposable writable fixture"
    );
}

#[tokio::test]
#[ignore = "requires the independent SFTP-only listener with extensions disabled"]
async fn extension_free_staging() {
    let ssh = Fixture::from_env().key_login().await;
    let (home, _) = ssh.list_sftp(None).await.unwrap();
    let root = [home.as_bytes(), b"/suite/staging/"].concat();
    let destination = [root.as_slice(), b"standard-new"].concat();
    let staged = ssh
        .stage_sftp_destination(
            &destination,
            &b"verified"[..],
            8,
            terminal_file_manager::ssh::SftpStageOptions {
                checksum: true,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(staged.verification().checksum_verified);
    assert!(!staged.verification().file_synced);
    let stage_path = staged.path().to_vec();
    let receipt = staged
        .publish(&destination, SftpCommit::Publish, None)
        .await
        .unwrap();
    assert!(receipt.remaining_stage.is_none());
    assert_published(&ssh, &stage_path, &destination, b"verified", false).await;
    check_restrictive_checksum(&ssh, &root).await;
    check_collision(&ssh, &root).await;
    ssh.disconnect().await.unwrap();
}

async fn check_restrictive_checksum(ssh: &Session, root: &[u8]) {
    let destination = [root, b"checksum-then-restrict"].concat();
    let bytes = b"independently checked before setting mode 0000";
    let stage = ssh
        .stage_sftp_destination(
            &destination,
            bytes.as_slice(),
            bytes.len() as u64,
            terminal_file_manager::ssh::SftpStageOptions {
                checksum: true,
                mode: Some(0),
                times: Some((51, 52)),
            },
            None,
        )
        .await
        .unwrap();
    assert!(stage.verification().checksum_verified && stage.verification().metadata_supported);
    let attrs = ssh.lstat_sftp(stage.path()).await.unwrap();
    assert_eq!(attrs.permissions.unwrap() & 0o777, 0);
    assert_eq!((attrs.atime, attrs.mtime), (Some(51), Some(52)));
    let error = ssh
        .read_sftp_range(stage.path(), 0, bytes.len(), None)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        io::ErrorKind::PermissionDenied,
        "fixture must be unprivileged"
    );
    stage
        .commit(&destination, SftpCommit::Publish, None)
        .await
        .unwrap();
    let published = ssh.lstat_sftp(&destination).await.unwrap();
    assert_eq!(published.size, Some(bytes.len() as u64));
    assert_eq!(published.permissions.unwrap() & 0o777, 0);
}

async fn check_collision(ssh: &Session, root: &[u8]) {
    let destination = [root, b"standard-occupied"].concat();
    let original = b"original destination";
    let contender = b"late contender";
    let stage = ssh
        .stage_sftp_destination(
            &destination,
            &contender[..],
            contender.len() as u64,
            Default::default(),
            None,
        )
        .await
        .unwrap();
    let path = stage.path().to_vec();
    ssh.stage_sftp(&destination, original, None).await.unwrap();
    let result = stage.publish(&destination, SftpCommit::Publish, None).await;
    assert!(matches!(result, Err(failure)
        if matches!(&failure.error, SftpMutation::Failed(error) if error.kind() == io::ErrorKind::AlreadyExists)));
    assert_eq!(
        ssh.read_sftp_range(&destination, 0, 100, None)
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        ssh.read_sftp_range(&path, 0, 100, None).await.unwrap(),
        contender
    );
}

async fn inspect_and_read(ssh: &Session) {
    inspect_links(ssh).await;
    let plain = ssh.inspect_sftp(b"suite/plain-file", None).await.unwrap();
    assert!(
        plain
            .canonical
            .unwrap()
            .as_bytes()
            .ends_with(b"/suite/plain-file")
    );
    assert_eq!(
        ssh.read_sftp_range(b"suite/plain-file", 2, 3, None)
            .await
            .unwrap(),
        b"xtu"
    );
    assert_eq!(
        ssh.read_sftp_range(b"suite/plain-file", 6, 8, None)
            .await
            .unwrap(),
        b"e\n"
    );
    assert_eq!(
        ssh.read_sftp_range(b"suite/linked-file", 0, 8, None)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported
    );
}

async fn inspect_links(ssh: &Session) {
    let attrs = ssh.stat_sftp(b"suite/linked-file").await.unwrap();
    assert_eq!((attrs.file_type(), attrs.size), (FileType::File, Some(8)));
    assert_eq!(
        ssh.lstat_sftp(b"suite/broken-link")
            .await
            .unwrap()
            .file_type(),
        FileType::Symlink
    );
    for (path, leaf) in [
        (b"suite/linked-file".as_slice(), b"plain-file".as_slice()),
        (b"suite/broken-link", b"missing"),
    ] {
        let details = ssh.inspect_sftp(path, None).await.unwrap();
        assert_eq!(details.attributes.file_type(), FileType::Symlink);
        let target = ssh.read_link_sftp(path).await;
        if enabled("RELATIVE_READLINK") {
            let target = target.unwrap_or_else(|error| panic!("{path:?}: {error}"));
            assert_eq!(details.link_target.as_ref(), Some(&target));
            assert_eq!(
                target.as_bytes().rsplit(|&byte| byte == b'/').next(),
                Some(leaf)
            );
        } else {
            // AsyncSSH's virtual chroot rejects reverse mapping a relative target.
            assert_eq!(target.unwrap_err().kind(), io::ErrorKind::NotFound);
            assert!(details.link_target.is_none());
        }
    }
}

async fn check_publish(
    ssh: &Session,
    stage: terminal_file_manager::ssh::SftpStage<'_>,
    stage_path: &[u8],
    destination: &[u8],
    bytes: &[u8],
) {
    let receipt = stage
        .publish(destination, SftpCommit::Publish, None)
        .await
        .unwrap();
    let retained = receipt.remaining_stage.is_some();
    if env::var("TFM_SSH_INTEROP_SFTPGO").as_deref() == Ok("1") {
        assert!(!retained);
    }
    assert_published(ssh, stage_path, destination, bytes, retained).await;
}

async fn assert_published(
    ssh: &Session,
    source: &[u8],
    destination: &[u8],
    bytes: &[u8],
    retained: bool,
) {
    assert_eq!(
        ssh.read_sftp_range(destination, 0, bytes.len(), None)
            .await
            .unwrap(),
        bytes
    );
    if retained {
        assert_eq!(
            ssh.read_sftp_range(source, 0, bytes.len(), None)
                .await
                .unwrap(),
            bytes
        );
    } else {
        assert_eq!(
            ssh.lstat_sftp(source).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}

async fn check_replace(ssh: &Session, destination: &[u8]) {
    let replacement = b"replacement bytes";
    let original = ssh
        .read_sftp_range(destination, 0, 100, None)
        .await
        .unwrap();
    let stage = ssh
        .stage_sftp_destination(
            destination,
            &replacement[..],
            replacement.len() as u64,
            Default::default(),
            None,
        )
        .await
        .unwrap();
    let path = stage.path().to_vec();
    match stage.commit(destination, SftpCommit::Replace, None).await {
        Ok(()) => assert_published(ssh, &path, destination, replacement, false).await,
        Err(SftpMutation::Failed(error))
            if env::var("TFM_SSH_INTEROP_SFTPGO").as_deref() != Ok("1")
                && error.kind() == io::ErrorKind::Other
                && error
                    .to_string()
                    .starts_with("SFTP standard rename failed:") =>
        {
            assert_eq!(
                ssh.read_sftp_range(destination, 0, 100, None)
                    .await
                    .unwrap(),
                original
            );
            assert_eq!(
                ssh.read_sftp_range(&path, 0, replacement.len(), None)
                    .await
                    .unwrap(),
                replacement
            );
        }
        Err(error) => panic!("SFTP replacement failed: {error:?}"),
    }
}
