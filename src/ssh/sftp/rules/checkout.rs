//! Discover a remote checkout through file metadata and bounded reads.
use std::io;

use russh_sftp::{
    client::{SftpSession, error::Error},
    protocol::{FileAttributes, FileType, SftpString, StatusCode},
};
use tokio::io::AsyncReadExt;

use super::join;

const FILE_LIMIT: u64 = 256 * 1024;

#[derive(Clone)]
pub(super) struct Checkout {
    pub root: Vec<u8>,
    pub git: Vec<u8>,
}

pub(super) async fn resolve(sftp: &SftpSession, path: &SftpString) -> io::Result<Vec<u8>> {
    let result = sftp.canonicalize(path.clone()).await.map_err(error)?;
    if !result.as_bytes().starts_with(b"/") {
        return Err(io::Error::other("SFTP returned a non-absolute ignore path"));
    }
    Ok(result.as_bytes().to_vec())
}

pub(super) async fn find(sftp: &SftpSession, root: &[u8]) -> io::Result<Option<Checkout>> {
    let dot = join(root, b".git");
    let Some(attrs) = metadata(sftp, &dot, true).await? else {
        return Ok(None);
    };
    let git = match attrs.file_type() {
        FileType::Dir => dot,
        FileType::File => worktree_directory(sftp, &dot, root).await?,
        _ => {
            return Err(io::Error::other(
                "Remote .git marker has an unavailable type",
            ));
        }
    };
    let common = optional_read(sftp, &join(&git, b"commondir"), true).await?;
    let git = match common {
        Some(path) => join(&git, marker_path(&path)?),
        None => git,
    };
    Ok(Some(Checkout {
        root: root.to_vec(),
        git,
    }))
}

async fn worktree_directory(sftp: &SftpSession, dot: &[u8], root: &[u8]) -> io::Result<Vec<u8>> {
    let request = read(sftp, dot).await?;
    let target = request
        .strip_prefix(b"gitdir:")
        .ok_or_else(|| io::Error::other("Invalid remote .git file"))?;
    Ok(join(root, marker_path(target)?))
}

fn marker_path(bytes: &[u8]) -> io::Result<&[u8]> {
    let path = bytes.trim_ascii();
    if path.is_empty() || path.contains(&0) {
        return Err(io::Error::other(
            "Remote Git marker does not contain a valid path",
        ));
    }
    Ok(path)
}

pub(super) async fn global(sftp: &SftpSession) -> io::Result<Vec<u8>> {
    let home = resolve(sftp, &SftpString::from(&b"."[..])).await?;
    for file in [
        join(&home, b".gitconfig"),
        join(&home, b".config/git/config"),
        b"/etc/gitconfig".to_vec(),
    ] {
        let Some(content) = text(sftp, &file, true).await? else {
            continue;
        };
        if let Some(path) = excludes_file(&content) {
            let bytes = path.as_bytes();
            return Ok(join(&home, bytes.strip_prefix(b"~/").unwrap_or(bytes)));
        }
    }
    Ok(join(&home, b".config/git/ignore"))
}

fn excludes_file(text: &str) -> Option<&str> {
    let mut core = false;
    let mut found = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            core = line.eq_ignore_ascii_case("[core]");
        } else if core
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("excludesfile")
        {
            let value = value.trim();
            found = Some(
                value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value),
            );
        }
    }
    found.filter(|value| !value.is_empty())
}

pub(super) async fn text(
    sftp: &SftpSession,
    path: &[u8],
    follow: bool,
) -> io::Result<Option<String>> {
    optional_read(sftp, path, follow)
        .await?
        .map(|data| {
            String::from_utf8(data)
                .map_err(|_| io::Error::other("Remote Git rule file is not UTF-8"))
        })
        .transpose()
}

async fn optional_read(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_last_global_core_excludes_file() {
        let data = "[core]\n excludesFile = old\n[other]\n excludesFile = ignored\n[CORE]\n ExcludesFile = \"~/with space\"";
        assert_eq!(excludes_file(data), Some("~/with space"));
        assert_eq!(excludes_file("[other]\n excludesFile = ignored"), None);
    }
}
