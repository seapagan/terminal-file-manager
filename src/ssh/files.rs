//! Bound SSH file reads and keep a worker slot until the underlying call returns.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::Path,
    time::Duration,
};

use russh::CryptoVec;
use tokio::{sync::Semaphore, time::timeout};

const MAX_FILE_WORKERS: usize = 4;
static FILE_WORKERS: Semaphore = Semaphore::const_new(MAX_FILE_WORKERS);
const KEY_BYTES: usize = 256 * 1024;

pub(super) async fn ordered<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    let permit = timeout(super::CONNECT_TIMEOUT, FILE_WORKERS.acquire())
        .await
        .map_err(|_| super::timed_out("Could not start SSH storage work before the deadline"))?
        .map_err(io::Error::other)?;
    // Once dispatched, wait for the actual result. Releasing the serial lane
    // on timeout could let a later edit overtake a still-running write.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|error| io::Error::other(format!("SSH storage work may have completed: {error}")))
}

pub(crate) async fn blocking<T, E>(
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<io::Error> + Send + 'static,
{
    run(&FILE_WORKERS, super::CONNECT_TIMEOUT, work).await
}

async fn run<T, E>(
    slots: &'static Semaphore,
    budget: Duration,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<io::Error> + Send + 'static,
{
    timeout(budget, async {
        let permit = slots.acquire().await.map_err(io::Error::other)?;
        tokio::task::spawn_blocking(move || {
            // A deadline or cancellation stops waiting. A stalled filesystem
            // syscall still owns this permit until the OS completes it.
            let _permit = permit;
            work()
        })
        .await
        .map_err(io::Error::other)?
    })
    .await
    .map_err(|_| super::timed_out("Reading SSH files timed out; check filesystem access"))?
}

pub(super) fn regular(path: &Path) -> io::Result<Option<File>> {
    match fs::metadata(path) {
        Ok(metadata) => check_regular(&metadata)?,
        Err(error) if genuinely_missing(path, &error) => return Ok(None),
        Err(error) => return Err(error),
    }
    open_regular(path).map(Some)
}

fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A concurrent replacement with a FIFO must not block this open.
        options.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOCTTY);
    }
    let file = options.open(path)?;
    check_regular(&file.metadata()?)?;
    Ok(file)
}

pub(super) fn read_without_links(path: &Path) -> io::Result<Option<File>> {
    match open_without_links(OpenOptions::new().read(true), path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

pub(super) fn lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    open_without_links(&mut options, path)
}

fn open_without_links(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    crate::settings::regular_or_missing(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOCTTY | nix::libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    check_regular(&metadata)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("SSH file must not be a reparse point"));
        }
    }
    Ok(file)
}

fn genuinely_missing(path: &Path, error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        && fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn check_regular(metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.is_file() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SSH file must resolve to a regular file",
        ))
    }
}

pub(super) fn text(file: File, limit: usize, exceeded: &str) -> io::Result<String> {
    let size = checked_size(&file, limit, exceeded)?;
    let mut text = String::with_capacity(size);
    file.take((limit + 1) as u64).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(limit_error(exceeded));
    }
    Ok(text)
}

pub(super) fn bytes(file: File, limit: usize, exceeded: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(checked_size(&file, limit, exceeded)?);
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(limit_error(exceeded));
    }
    Ok(bytes)
}

pub(super) fn key_bytes(path: &Path) -> io::Result<Option<CryptoVec>> {
    read_key_bytes(path, false)
}

pub(super) fn private_key_bytes(path: &Path) -> io::Result<Option<CryptoVec>> {
    read_key_bytes(path, true)
}

fn read_key_bytes(path: &Path, private: bool) -> io::Result<Option<CryptoVec>> {
    let Some(mut file) = regular(path)? else {
        return Ok(None);
    };
    if private {
        check_private_key(&file)?;
    }
    let size = checked_size(&file, KEY_BYTES, "SSH key file exceeds 256 KiB")?;
    // Read directly into zeroizing storage, including the final EOF check.
    let mut bytes = CryptoVec::new_zeroed(size + 1);
    file.read_exact(&mut bytes[..size])?;
    if file.read(&mut bytes[size..])? != 0 {
        return Err(limit_error("SSH key file grew while being read"));
    }
    bytes.resize(size);
    Ok(Some(bytes))
}

#[cfg(unix)]
fn check_private_key(file: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    if metadata.uid() == nix::unistd::getuid().as_raw() && metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH private key permissions are too open",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn check_private_key(file: &File) -> io::Result<()> {
    crate::owner::windows::check_private_key(file)
}

fn checked_size(file: &File, limit: usize, exceeded: &str) -> io::Result<usize> {
    let size = file.metadata()?.len();
    if size > limit as u64 {
        Err(limit_error(exceeded))
    } else {
        Ok(size as usize)
    }
}

fn limit_error(exceeded: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, exceeded)
}

#[cfg(test)]
mod tests;
