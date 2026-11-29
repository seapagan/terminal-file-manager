//! Recent successful manual SSH endpoints, newest first.
use super::endpoint::Endpoint;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const LIMIT: usize = 24;
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Default)]
pub(crate) struct History(Vec<Endpoint>);

impl History {
    pub(crate) fn entries(&self) -> &[Endpoint] {
        &self.0
    }

    pub(crate) fn record(&mut self, endpoint: Endpoint) {
        self.0.retain(|previous| previous != &endpoint);
        self.0.insert(0, endpoint);
        self.0.truncate(LIMIT);
    }

    pub(crate) fn load(path: &Path) -> io::Result<Self> {
        crate::settings::regular_or_missing(path)?;
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("SSH endpoint history exceeds 128 KiB"));
        }
        let mut entries = Vec::new();
        for endpoint in text.lines().filter_map(Endpoint::parse) {
            if !entries.contains(&endpoint) {
                entries.push(endpoint);
            }
            if entries.len() == LIMIT {
                break;
            }
        }
        Ok(Self(entries))
    }

    pub(crate) fn save_recent(path: &Path, endpoint: Endpoint) -> io::Result<()> {
        let lock_path = path.with_extension("lock");
        let parent = lock_path
            .parent()
            .ok_or_else(|| io::Error::other("history has no directory"))?;
        fs::create_dir_all(parent)?;
        crate::settings::regular_or_missing(&lock_path)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        // Merge with the latest file so an older TFM process cannot erase a newer entry.
        with_lock(lock, || {
            let mut history = Self::load(path)?;
            history.record(endpoint);
            let text = history
                .0
                .iter()
                .map(Endpoint::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            crate::settings::atomic_write(path, &(text + "\n"))
        })
    }
}

fn with_lock(lock: fs::File, write: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    lock.try_lock().map_err(io::Error::other)?;
    let result = write();
    // A forked child can retain the descriptor until exec.
    result.and(lock.unlock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn history_lock_releases_while_child_retains_descriptor() {
        use std::process::{Command, Stdio};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-history.lock");
        let lock = fs::File::create(&path).unwrap();
        let inherited = lock.try_clone().unwrap();
        let contender = fs::File::open(&path).unwrap();
        let mut child = None;
        let mut contention = false;
        let result = with_lock(lock, || {
            // Keep the child's inherited descriptor open until the parent closes stdin.
            child = Some(
                Command::new("/bin/cat")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::from(inherited))
                    .spawn()?,
            );
            contention = matches!(contender.try_lock(), Err(fs::TryLockError::WouldBlock));
            Err(io::Error::other("history write failed"))
        });
        let reacquired = contender.try_lock();
        assert!(child.unwrap().wait().unwrap().success());
        assert!(contention);
        assert_eq!(result.unwrap_err().to_string(), "history write failed");
        reacquired.unwrap();
    }

    #[test]
    fn history_merges_normalizes_and_caps_without_credential_text() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("ssh-history");
        fs::write(&file, "alice:password@host\nalice@HOST\nalice@host:22\n").unwrap();
        for n in 0..LIMIT + 2 {
            History::save_recent(&file, Endpoint::parse(&format!("alice@server{n}")).unwrap())
                .unwrap();
        }
        History::save_recent(&file, Endpoint::parse("alice@SERVER4:22").unwrap()).unwrap();
        let history = History::load(&file).unwrap();
        assert_eq!(history.entries().len(), LIMIT);
        assert_eq!(history.entries()[0].to_string(), "alice@server4:22");
        let text = fs::read_to_string(file).unwrap();
        assert_eq!(text.matches("alice@server4:22").count(), 1);
        assert!(!text.contains("password"));
        assert!(!text.contains("alice@server0:22"));
    }
}
