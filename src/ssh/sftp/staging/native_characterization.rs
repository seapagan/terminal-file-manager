use super::*;
use crate::ssh::Credentials;
use std::{env, fs, path::PathBuf};

#[tokio::test]
#[ignore = "requires the disposable writable native SSH fixture"]
async fn native_namespace_and_read_handle() {
    let root = PathBuf::from(env::var_os("TFM_SSH_INTEROP_ROOT").expect("use the native launcher"));
    let marker = env::var("TFM_SSH_INTEROP_WRITABLE_MARKER").expect("use the writable fixture");
    let ssh = connect(&root).await;
    characterize(&ssh, &root, &marker).await;
    ssh.disconnect().await.unwrap();
}

async fn connect(root: &std::path::Path) -> Session {
    let port = env::var("TFM_SSH_INTEROP_PORT").unwrap().parse().unwrap();
    let user = env::var("TFM_SSH_INTEROP_USER").unwrap();
    Session::connect(
        "127.0.0.1",
        port,
        &user,
        russh::keys::load_public_key(root.join("fixture/host.pub")).unwrap(),
        Credentials::PrivateKey {
            path: &root.join("client"),
            passphrase: None,
        },
    )
    .await
    .unwrap()
}

async fn characterize(ssh: &Session, root: &std::path::Path, marker: &str) {
    assert_eq!(
        ssh.read_sftp_range(b"suite/staging/writable-marker", 0, marker.len(), None)
            .await
            .unwrap(),
        marker.as_bytes(),
    );
    let (home, _) = ssh.list_sftp(None).await.unwrap();
    let home = home
        .as_bytes()
        .strip_suffix(b"/")
        .unwrap_or(home.as_bytes());
    let path = |name: &[u8]| [home, b"/suite/staging/", name].concat();

    let payload = b"source payload";
    let source = path(b"R1b-Case");
    ssh.stage_sftp(&source, payload, None).await.unwrap();
    let expected_insensitive = cfg!(any(target_os = "macos", windows));
    let local_root = root.join("remote/suite/staging");
    let case_insensitive = local_root.join("r1b-case").is_file();
    println!("Native case-insensitive lookup: {case_insensitive}");
    assert_eq!(
        case_insensitive, expected_insensitive,
        "unexpected volume case semantics"
    );
    let leaf_alias = path(b"r1b-case");
    let ancestor_alias = [home, b"/suite/Staging/R1b-Case"].concat();
    namespace(ssh, &source, &leaf_alias, &ancestor_alias).await;
    if case_insensitive {
        for target in [&leaf_alias, &ancestor_alias] {
            assert_alias_preserves_original(ssh, &source, target, payload).await;
        }
    }
    characterize_handle(ssh, &source, payload).await;
    characterize_rename(
        ssh,
        &source,
        &leaf_alias,
        &local_root,
        payload,
        case_insensitive,
    )
    .await;
    assert_eq!(
        fs::read_to_string(local_root.join("writable-marker")).unwrap(),
        marker,
        "fixture sentinel changed",
    );
}

async fn assert_alias_preserves_original(
    ssh: &Session,
    source: &[u8],
    target: &[u8],
    payload: &[u8],
) {
    assert!(matches!(
        ssh.stage_sftp(target, b"unapproved replacement", None)
            .await,
        Err(SftpMutation::Failed(_))
    ));
    assert_eq!(
        ssh.read_sftp_range(source, 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}

async fn namespace(ssh: &Session, source: &[u8], leaf: &[u8], ancestor: &[u8]) {
    for (description, path) in [
        ("exact", source),
        ("case leaf", leaf),
        ("case ancestor", ancestor),
    ] {
        let evidence = ssh.inspect_sftp(path, None).await;
        println!("Native {description}: {evidence:?}");
        assert_eq!(
            evidence.is_ok(),
            description == "exact" || cfg!(any(windows, target_os = "macos"))
        );
    }
    #[cfg(windows)]
    characterize_windows_pathnames(ssh, source).await;
}

#[cfg(windows)]
async fn characterize_windows_pathnames(ssh: &Session, source: &[u8]) {
    let mut native_separator = source.to_vec();
    let separator = native_separator
        .iter()
        .rposition(|byte| *byte == b'/')
        .unwrap();
    native_separator[separator] = b'\\';
    for (description, alias) in [
        ("native separator", native_separator),
        ("trailing dot", [source, b"."].concat()),
        ("trailing space", [source, b" "].concat()),
        ("default data stream", [source, b"::$DATA"].concat()),
    ] {
        let evidence = ssh.inspect_sftp(&alias, None).await;
        println!("Win32 {description}: {evidence:?}");
    }
}

async fn characterize_handle(ssh: &Session, source: &[u8], payload: &[u8]) {
    let (result, _) = ssh
        .sftp_mutation(None, async |sftp, _, _, _| {
            let path = SftpString::from(source);
            let named = sftp.lstat(path.clone()).await.unwrap().attrs;
            let handle = sftp
                .open(path, OpenFlags::READ, FileAttributes::default())
                .await
                .unwrap()
                .handle;
            let opened = sftp.fstat(handle.clone()).await.unwrap().attrs;
            sftp.close(handle).await.unwrap();
            Ok((named, opened))
        })
        .await;
    let (named, opened) = result.unwrap();
    println!("Native read LSTAT {named:?}; FSTAT {opened:?}");
    let mode = named.permissions.expect("named file mode");
    let requested = if mode & 0o200 == 0 { 0o600 } else { 0o400 };
    let change = ssh
        .chmod_sftp_operation(source, &named, None, requested, None)
        .await;
    let after = ssh.lstat_sftp(source).await.unwrap();
    println!("Native guarded chmod to {requested:04o}: {change:?}; LSTAT {after:?}");
    if change.is_ok() {
        assert_eq!(after.permissions.unwrap() & 0o7777, requested);
    }
    assert_eq!(
        ssh.read_sftp_range(source, 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}

async fn characterize_rename(
    ssh: &Session,
    source: &[u8],
    target: &[u8],
    local_root: &std::path::Path,
    payload: &[u8],
    insensitive: bool,
) {
    let expected = ssh.lstat_sftp(source).await.unwrap();
    let previous = insensitive.then_some(&expected);
    let result = ssh
        .rename_sftp_operation(source, &expected, None, target, previous, None)
        .await;
    let names: Vec<_> = fs::read_dir(local_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let original_name = names.iter().any(|name| name == "R1b-Case");
    let requested_name = names.iter().any(|name| name == "r1b-case");
    println!(
        "Native case-only rename: {result:?}; original spelling {original_name}; requested spelling {requested_name}"
    );
    assert_ne!(original_name, requested_name);
    let observed = if requested_name { target } else { source };
    assert_eq!(
        ssh.read_sftp_range(observed, 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}
