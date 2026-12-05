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

pub(super) async fn blocking<T, E>(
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
    Ok(Some(file))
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

pub(super) fn key_bytes(path: &Path) -> io::Result<Option<CryptoVec>> {
    let Some(mut file) = regular(path)? else {
        return Ok(None);
    };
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
