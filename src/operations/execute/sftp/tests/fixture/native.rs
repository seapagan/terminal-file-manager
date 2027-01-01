use std::{fs, io, io::Write, time::Duration};

pub(super) fn write_fixture_download(
    path: &std::path::Path,
    bytes: &[u8],
    mtime: Option<u32>,
) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    if let Some(seconds) = mtime {
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.into()))?;
    }
    Ok(())
}
