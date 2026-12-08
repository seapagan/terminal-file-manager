//! SFTP metadata and bounded reads for Git rule discovery.
use std::io;

use russh_sftp::{
    client::{SftpSession, error::Error},
    protocol::{FileAttributes, FileType, SftpString, StatusCode},
};
use tokio::io::AsyncReadExt;

use super::{Admin, join};
use crate::fs::rules::excludes_file;

const FILE_LIMIT: u64 = 256 * 1024;

pub(super) async fn resolve(sftp: &SftpSession, path: &SftpString) -> io::Result<Vec<u8>> {
    let result = sftp.canonicalize(path.clone()).await.map_err(error)?;
    if !result.as_bytes().starts_with(b"/") {
        return Err(io::Error::other("SFTP returned a non-absolute ignore path"));
    }
    Ok(result.as_bytes().to_vec())
}

pub(super) async fn admin(sftp: &SftpSession, path: &[u8]) -> io::Result<Option<Admin>> {
    let Some(attrs) = metadata(sftp, path, false).await? else {
        return Ok(None);
    };
    let attrs = if attrs.file_type().is_symlink() {
        metadata(sftp, path, true)
            .await?
            .ok_or_else(|| io::Error::other("Remote .git marker has no resolvable target"))?
    } else {
        attrs
    };
    match attrs.file_type() {
        FileType::Dir => Ok(Some(Admin::Directory)),
        FileType::File => read(sftp, path)
            .await
            .map(|bytes| Some(Admin::Pointer(bytes))),
        _ => Err(io::Error::other(
            "Remote .git marker has an unavailable type",
        )),
    }
}

pub(super) async fn global(
    sftp: &SftpSession,
    root: &[u8],
    git: &[u8],
) -> io::Result<Option<Vec<u8>>> {
    let home = resolve(sftp, &SftpString::from(&b"."[..])).await?;
    let mut selected = None;
    for file in [
        b"/etc/gitconfig".to_vec(),
        join(&home, b".config/git/config"),
        join(&home, b".gitconfig"),
        join(git, b"config"),
    ] {
        let Some(content) = optional_read(sftp, &file, true).await? else {
            continue;
        };
        if let Some(path) = excludes_file(&content).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{}: {error}", String::from_utf8_lossy(&file)),
            )
        })? {
            selected = Some(path);
        }
    }
    Ok(excludes_path(sftp, root, &home, selected.as_deref()).await)
}

async fn excludes_path(
    sftp: &SftpSession,
    root: &[u8],
    home: &[u8],
    selected: Option<&[u8]>,
) -> Option<Vec<u8>> {
    match selected {
        Some([] | b"/dev/null") => None,
        Some(path) if path.eq_ignore_ascii_case(b"NUL") && windows_drive_path(sftp, home).await => {
            None
        }
        Some(path) => Some(match path.strip_prefix(b"~/") {
            Some(relative) => join(home, relative),
            None => join(root, path),
        }),
        None => Some(join(home, b".config/git/ignore")),
    }
}

async fn windows_drive_path(sftp: &SftpSession, home: &[u8]) -> bool {
    let [b'/', drive, b':', b'/', ..] = home else {
        return false;
    };
    if !drive.is_ascii_alphabetic() {
        return false;
    }
    // Win32 OpenSSH canonicalizes both slash-prefixed SFTP paths and native
    // absolute drive paths. Confirm that alias before treating NUL as reserved.
    let windows: Vec<_> = home[1..]
        .iter()
        .map(|&byte| if byte == b'/' { b'\\' } else { byte })
        .collect();
    resolve(sftp, &SftpString::from(windows.as_slice()))
        .await
        .is_ok_and(|actual| actual.eq_ignore_ascii_case(home))
}

pub(super) async fn optional_read(
    sftp: &SftpSession,
    path: &[u8],
    follow: bool,
) -> io::Result<Option<Vec<u8>>> {
    let Some(attrs) = metadata(sftp, path, follow).await? else {
        return Ok(None);
    };
    if !follow && attrs.file_type().is_symlink() {
        return Ok(None);
    }
    if !attrs.file_type().is_file() {
        return Err(io::Error::other(
            "Remote Git rule source is not a regular file",
        ));
    }
    read(sftp, path).await.map(Some)
}

async fn metadata(
    sftp: &SftpSession,
    path: &[u8],
    follow: bool,
) -> io::Result<Option<FileAttributes>> {
    let path = SftpString::from(path);
    let result = if follow {
        sftp.metadata(path).await
    } else {
        sftp.symlink_metadata(path).await
    };
    match result {
        Ok(attrs) => Ok(Some(attrs)),
        Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(err) => Err(error(err)),
    }
}

async fn read(sftp: &SftpSession, path: &[u8]) -> io::Result<Vec<u8>> {
    let mut file = sftp.open(SftpString::from(path)).await.map_err(error)?;
    let mut bytes = Vec::new();
    let read = (&mut file)
        .take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await;
    let closed = file.close().await;
    read?;
    closed?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(io::Error::other("Remote Git rule source exceeds 256 KiB"));
    }
    Ok(bytes)
}

fn error(err: Error) -> io::Error {
    super::super::sftp_error("Reading remote Git rules", err)
}
