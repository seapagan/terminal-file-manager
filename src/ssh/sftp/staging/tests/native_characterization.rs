use super::*;
use crate::ssh::Credentials;
use std::{env, fs, path::PathBuf};

#[cfg(windows)]
#[path = "native_characterization/windows_timestamps.rs"]
mod windows_timestamps;

#[tokio::test]
#[ignore = "requires the disposable writable native SSH fixture"]
async fn native_filesystem_operations() {
    let root = PathBuf::from(env::var_os("TFM_SSH_INTEROP_ROOT").expect("use the native launcher"));
    let marker = env::var("TFM_SSH_INTEROP_WRITABLE_MARKER").expect("use the writable fixture");
    let ssh = connect(&root).await;
    let staging = staging_path(&ssh, &marker).await;
    let (result, _) = ssh
        .sftp_mutation((None, None), async |sftp, _, _, _| {
            if let Ok(legacy) = env::var("TFM_SSH_INTEROP_LEGACY_TEMP") {
                println!("Legacy fixture ancestry under {legacy:?}");
                observe_ancestors(sftp, legacy.as_bytes()).await;
            }
            println!(
                "Current fixture ancestry under {:?}",
                SftpString::from(staging.as_slice())
            );
            let reachable = observe_ancestors(sftp, &staging).await;
            ordinary_operations(sftp, &staging).await?;
            assert!(
                reachable,
                "raw file operations worked but the guard's ancestor lookups failed"
            );
            Ok(())
        })
        .await;
    result.unwrap();
    #[cfg(windows)]
    {
        windows_timestamps::characterize(&ssh, &staging).await;
        Box::pin(crate::operations::native_compressed_upload(
            &ssh,
            &staging,
            &root.join("remote/suite/staging"),
        ))
        .await;
    }
    ssh.disconnect().await.unwrap();
}

async fn observe_ancestors(sftp: &RawSftpSession, path: &[u8]) -> bool {
    let mut reachable = true;
    for end in std::iter::once(1)
        .chain((1..path.len()).filter(|&index| path[index] == b'/'))
        .chain([path.len()])
    {
        let prefix = SftpString::from(&path[..end]);
        let observed = trace("LSTAT", &prefix, sftp.lstat(prefix.clone()).await);
        reachable &= observed.is_ok_and(|reply| reply.attrs.file_type() == FileType::Dir);
    }
    reachable
}

async fn ordinary_operations(sftp: &RawSftpSession, staging: &[u8]) -> Result<(), SftpMutation> {
    let file = SftpString::from([staging, b"/r1b-ordinary"].concat());
    let bytes = b"ordinary SFTP data";
    let absent = sftp.lstat(file.clone()).await;
    println!("LSTAT before create {file:?}: {:?}", absent.as_ref().err());
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let writer = trace(
        "OPEN exclusive",
        &file,
        sftp.open(file.clone(), flags, FileAttributes::default())
            .await,
    )?
    .handle;
    trace(
        "WRITE",
        &file,
        sftp.write(writer.clone(), 0, bytes.to_vec()).await,
    )?;
    trace("CLOSE writer", &file, sftp.close(writer).await)?;
    let observed = trace("LSTAT after close", &file, sftp.lstat(file.clone()).await)?.attrs;
    assert_eq!(
        (observed.file_type(), observed.size),
        (FileType::File, Some(bytes.len() as u64))
    );
    let reader = trace(
        "OPEN read",
        &file,
        sftp.open(file.clone(), OpenFlags::READ, FileAttributes::default())
            .await,
    )?
    .handle;
    let read = trace(
        "READ",
        &file,
        sftp.read(reader.clone(), 0, bytes.len() as u32).await,
    )?;
    trace("CLOSE reader", &file, sftp.close(reader).await)?;
    assert_eq!(read.data, bytes);
    trace("REMOVE", &file, sftp.remove(file.clone()).await)?;
    assert!(
        matches!(absent, Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile),
        "ordinary file I/O worked but LSTAT of the absent destination did not report NotFound"
    );
    Ok(())
}

fn trace<T>(
    operation: &str,
    path: &SftpString,
    result: Result<T, Error>,
) -> Result<T, SftpMutation> {
    match &result {
        Ok(_) => println!("{operation} {path:?}: OK"),
        Err(error) => println!("{operation} {path:?}: {error:?}"),
    }
    result.map_err(|error| SftpMutation::Failed(sftp_error(operation, error)))
}

#[tokio::test]
#[ignore = "requires the disposable writable native SSH fixture"]
async fn native_namespace_and_read_handle() {
    let root = PathBuf::from(env::var_os("TFM_SSH_INTEROP_ROOT").expect("use the native launcher"));
    let marker = env::var("TFM_SSH_INTEROP_WRITABLE_MARKER").expect("use the writable fixture");
    let ssh = std::sync::Arc::new(connect(&root).await);
    let staging = staging_path(&ssh, &marker).await;
    characterize(&ssh, &root, &marker, &staging).await;
    Box::pin(crate::operations::native_claim_equivalence(
        ssh.clone(),
        &staging,
        cfg!(any(target_os = "macos", windows)),
    ))
    .await;
    std::sync::Arc::try_unwrap(ssh)
        .ok()
        .unwrap()
        .disconnect()
        .await
        .unwrap();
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

async fn staging_path(ssh: &Session, marker: &str) -> Vec<u8> {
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
    [home, b"/suite/staging"].concat()
}

async fn characterize(ssh: &Session, root: &std::path::Path, marker: &str, staging: &[u8]) {
    let payload = b"source payload";
    let source = [staging, b"/R1b-Case"].concat();
    ssh.stage_sftp(&source, payload, None).await.unwrap();
    let local_root = root.join("remote/suite/staging");
    let case_insensitive = local_root.join("r1b-case").is_file();
    println!("Native case-insensitive lookup: {case_insensitive}");
    assert_eq!(
        case_insensitive,
        cfg!(any(target_os = "macos", windows)),
        "unexpected volume case semantics"
    );
    let leaf_alias = [staging, b"/r1b-case"].concat();
    let remote = staging.strip_suffix(b"/suite/staging").unwrap();
    let ancestor_alias = [remote, b"/suite/Staging/R1b-Case"].concat();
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
    Box::pin(crate::operations::native_recursive_collision(
        ssh,
        staging,
        &root.join("local"),
        case_insensitive,
    ))
    .await;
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
    let named = ssh.lstat_sftp(source).await.unwrap();
    let size = named.size.unwrap() as usize;
    let bytes = ssh.read_sftp_range(source, 0, size, None).await.unwrap();
    for (description, alias) in [
        ("native separator", native_separator),
        ("trailing dot", [source, b"."].concat()),
        ("trailing space", [source, b" "].concat()),
        ("default data stream", [source, b"::$DATA"].concat()),
    ] {
        let evidence = ssh.inspect_sftp(&alias, None).await;
        println!("Win32 {description}: {evidence:?}");
        let refusal = ssh
            .chmod_sftp_operation(&alias, &named, None, 0o400, None)
            .await;
        assert!(
            matches!(refusal, Err(SftpMutation::Failed(error)) if error.kind() == io::ErrorKind::InvalidInput)
        );
        let after = ssh.lstat_sftp(source).await.unwrap();
        assert!(same_stage(&named, &after));
        assert_eq!(
            ssh.read_sftp_range(source, 0, size, None).await.unwrap(),
            bytes
        );
    }
}

async fn characterize_handle(ssh: &Session, source: &[u8], payload: &[u8]) {
    let (result, _) = ssh
        .sftp_mutation((None, None), async |sftp, _, _, _| {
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
    verify_streamed_copy(ssh, source, &named, payload).await;
    let mode = named.permissions.expect("named file mode");
    let requested = if mode & 0o200 == 0 { 0o600 } else { 0o400 };
    let change = ssh
        .chmod_sftp_operation(source, &named, None, requested, None)
        .await;
    let after = ssh.lstat_sftp(source).await.unwrap();
    println!("Native guarded chmod to {requested:04o}: {change:?}; LSTAT {after:?}");
    change.unwrap();
    assert_eq!(after.permissions.unwrap() & 0o7777, requested);
    assert_eq!(
        ssh.read_sftp_range(source, 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}

async fn verify_streamed_copy(
    ssh: &Session,
    source: &[u8],
    named: &FileAttributes,
    payload: &[u8],
) {
    let destination = [source, b"-copy"].concat();
    let stage = ssh
        .stage_sftp_copy(
            source,
            named,
            (&destination, &private_sibling(&destination).unwrap()),
            SftpStageOptions::default(),
            true,
            (None, None),
        )
        .await
        .unwrap();
    assert_eq!(
        ssh.read_sftp_range(stage.path(), 0, payload.len(), None)
            .await
            .unwrap(),
        payload,
    );
    stage.discard(None).await.unwrap();
}

async fn characterize_rename(
    ssh: &Session,
    source: &[u8],
    target: &[u8],
    local_root: &std::path::Path,
    payload: &[u8],
    insensitive: bool,
) {
    use crate::operations::Outcome;
    let result = Box::pin(crate::operations::native_case_only_rename(
        ssh, source, target,
    ))
    .await;
    let names: Vec<_> = fs::read_dir(local_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let original_name = names.iter().any(|name| name == "R1b-Case");
    let requested_name = names.iter().any(|name| name == "r1b-case");
    println!(
        "Native case-only rename: {:?}; original spelling {original_name}; requested spelling {requested_name}",
        result.outcome,
    );
    if ssh.is_win32_openssh() && insensitive {
        assert_eq!(result.outcome, Outcome::Failed, "{result:?}");
        assert!(result.detail.contains("Win32 OpenSSH cannot safely rename"));
        assert!(!result.destination_committed);
        assert!(original_name && !requested_name);
    } else {
        assert_eq!(result.outcome, Outcome::Completed, "{result:?}");
        assert!(result.destination_committed);
        assert!(!original_name && requested_name);
    }
    let observed = if requested_name { target } else { source };
    assert_eq!(
        ssh.read_sftp_range(observed, 0, payload.len(), None)
            .await
            .unwrap(),
        payload
    );
}
