use super::*;

pub(super) async fn characterize(ssh: &Session, staging: &[u8]) {
    let (result, _) = ssh
        .sftp_mutation((None, None), async |wire, _, _, _| {
            for (label, flags) in [
                ("write", OpenFlags::WRITE),
                ("read/write", OpenFlags::READ | OpenFlags::WRITE),
            ] {
                observe(wire, staging, label, flags).await?;
            }
            Ok(())
        })
        .await;
    result.unwrap();
}

async fn observe(
    wire: &RawSftpSession,
    staging: &[u8],
    label: &str,
    flags: OpenFlags,
) -> Result<(), SftpMutation> {
    let path = SftpString::from([staging, b"/r6-timestamp-probe"].concat());
    let create = FileAttributes {
        permissions: Some(0o600),
        ..Default::default()
    };
    let writer = trace(
        "OPEN timestamp probe",
        &path,
        wire.open(
            path.clone(),
            flags | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            create,
        )
        .await,
    )?
    .handle;
    trace(
        "WRITE timestamp probe",
        &path,
        wire.write(writer.clone(), 0, b"timestamp probe".to_vec())
            .await,
    )?;
    compare_timestamp_updates(wire, &path, label, writer).await?;
    trace(
        "REMOVE timestamp probe",
        &path,
        wire.remove(path.clone()).await,
    )?;
    Ok(())
}

async fn compare_timestamp_updates(
    wire: &RawSftpSession,
    path: &SftpString,
    label: &str,
    writer: SftpHandle,
) -> Result<(), SftpMutation> {
    let times = |seconds| FileAttributes {
        atime: Some(seconds),
        mtime: Some(seconds),
        ..Default::default()
    };
    let before_close = wire.fsetstat(writer.clone(), times(1_700_000_000)).await;
    println!("Win32 timestamp FSETSTAT {label}: {before_close:?}");
    let open = trace(
        "FSTAT timestamp probe",
        path,
        wire.fstat(writer.clone()).await,
    )?
    .attrs;
    trace("CLOSE timestamp probe", path, wire.close(writer).await)?;
    let closed = trace(
        "LSTAT timestamp probe",
        path,
        wire.lstat(path.clone()).await,
    )?
    .attrs;
    println!(
        "Win32 {label} OPEN/CLOSE size and mtime: {:?} -> {:?}",
        (open.size, open.mtime),
        (closed.size, closed.mtime)
    );
    if before_close.is_ok() {
        assert_eq!(closed.mtime, Some(1_700_000_000));
    }
    let after_close = wire.setstat(path.clone(), times(1_700_000_001)).await;
    println!("Win32 timestamp SETSTAT after {label} CLOSE: {after_close:?}");
    if after_close.is_ok() {
        let observed = trace(
            "LSTAT timestamp probe",
            path,
            wire.lstat(path.clone()).await,
        )?
        .attrs;
        assert_eq!(observed.mtime, Some(1_700_000_001));
    }
    Ok(())
}
