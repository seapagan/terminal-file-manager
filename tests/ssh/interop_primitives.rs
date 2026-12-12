use super::*;
use terminal_file_manager::ssh::{SftpCommit, SftpMutation};

#[tokio::test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn read_primitives() {
    let ssh = Fixture::from_env().key_login().await;
    inspect_and_read(&ssh).await;
    ssh.disconnect().await.unwrap();
}

#[tokio::test]
#[ignore = "requires an independently provisioned writable Docker fixture; use a tests/fixtures/ssh launcher"]
async fn staging_primitives() {
    let ssh = Fixture::from_env().key_login().await;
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
    check_replace(&ssh, &root, &finished).await;
    if env::var("TFM_SSH_INTEROP_SFTPGO").as_deref() == Ok("1") {
        check_sftpgo_rename(&ssh, &root).await;
    }
    ssh.disconnect().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the independent SFTP-only listener with extensions disabled"]
async fn extension_free_staging() {
    let ssh = Fixture::from_env().key_login().await;
    let (home, _) = ssh.list_sftp(None).await.unwrap();
    let root = [home.as_bytes(), b"/suite/staging/"].concat();
    let destination = [root.as_slice(), b"hardlink-unavailable"].concat();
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
    assert!(
        matches!(staged.commit(&destination, SftpCommit::Publish, None).await,
        Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Unsupported)
    );
    assert_eq!(
        ssh.lstat_sftp(&destination).await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    check_extension_free_rename(&ssh, &root).await;
    ssh.disconnect().await.unwrap();
}

async fn check_extension_free_rename(ssh: &Session, root: &[u8]) {
    let destination = [root, b"standard-new"].concat();
    let staged = ssh
        .stage_sftp_destination(&destination, &b"verified"[..], 8, Default::default(), None)
        .await
        .unwrap();
    let stage = staged.path().to_vec();
    let receipt = staged
        .publish(&destination, SftpCommit::RenameNew, None)
        .await
        .unwrap();
    assert!(receipt.remaining_stage.is_none());
    assert_eq!(
        ssh.lstat_sftp(&stage).await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        ssh.read_sftp_range(&destination, 0, 8, None).await.unwrap(),
        b"verified"
    );
    check_rename_collision(ssh, root, false).await;
}

async fn check_sftpgo_rename(ssh: &Session, root: &[u8]) {
    let destination = [root, b"standard-new"].concat();
    let staged = ssh
        .stage_sftp_destination(&destination, &b"verified"[..], 8, Default::default(), None)
        .await
        .unwrap();
    let stage = staged.path().to_vec();
    let result = staged
        .commit(&destination, SftpCommit::RenameNew, None)
        .await;
    assert_sftpgo_refusal(result);
    assert_eq!(
        ssh.lstat_sftp(&destination).await.unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        ssh.read_sftp_range(&stage, 0, 8, None).await.unwrap(),
        b"verified"
    );
    check_rename_collision(ssh, root, true).await;
}

fn assert_sftpgo_refusal(result: Result<(), SftpMutation>) {
    assert!(matches!(
        result, Err(SftpMutation::Failed(error))
            if error.kind() == io::ErrorKind::Unsupported && error.to_string().contains("SFTPGo")
    ));
}

async fn check_rename_collision(ssh: &Session, root: &[u8], sftpgo: bool) {
    let destination = [root, b"standard-occupied"].concat();
    let stage = [root, b"standard-stage"].concat();
    let original = b"original standard destination";
    let contender = b"late contender";
    ssh.stage_sftp(&destination, original, None).await.unwrap();
    let receipt = ssh
        .stage_sftp(&stage, contender, None)
        .await
        .unwrap()
        .commit(&destination, SftpCommit::RenameNew, None)
        .await;
    if sftpgo {
        assert_sftpgo_refusal(receipt);
    } else {
        assert!(
            matches!(&receipt, Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Other),
            "{receipt:?}"
        );
    }
    assert_eq!(
        ssh.read_sftp_range(&destination, 0, 100, None)
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        ssh.read_sftp_range(&stage, 0, 100, None).await.unwrap(),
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
    let published = report_extension(
        "hardlink",
        stage.commit(destination, SftpCommit::Publish, None).await,
    );
    if published {
        assert_eq!(
            ssh.read_sftp_range(destination, 0, bytes.len(), None)
                .await
                .unwrap(),
            bytes
        );
    } else {
        assert_eq!(
            ssh.stat_sftp(destination).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    assert_eq!(
        ssh.read_sftp_range(stage_path, 0, bytes.len(), None)
            .await
            .unwrap(),
        bytes
    );
}

async fn check_replace(ssh: &Session, root: &[u8], destination: &[u8]) {
    let path = [root, b"replacement"].concat();
    let replacement = b"replacement bytes";
    const ORIGINAL: &[u8] = b"previous destination";
    if ssh
        .stat_sftp(destination)
        .await
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        ssh.stage_sftp(destination, ORIGINAL, None).await.unwrap();
    }
    let original = ssh
        .read_sftp_range(destination, 0, 100, None)
        .await
        .unwrap();
    let stage = ssh.stage_sftp(&path, replacement, None).await.unwrap();
    let result = stage.commit(destination, SftpCommit::Replace, None).await;
    if report_extension("posix-rename", result) {
        assert_eq!(
            ssh.read_sftp_range(destination, 0, replacement.len(), None)
                .await
                .unwrap(),
            replacement
        );
        assert_eq!(
            ssh.stat_sftp(&path).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    } else {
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
}

fn report_extension(name: &str, result: Result<(), SftpMutation>) -> bool {
    match result {
        Ok(()) => {
            println!("SFTP {name}: acknowledged");
            true
        }
        Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::Unsupported => {
            println!("SFTP {name}: unavailable");
            false
        }
        Err(error) => panic!("SFTP {name}: {error:?}"),
    }
}
