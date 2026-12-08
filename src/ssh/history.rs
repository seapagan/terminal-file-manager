//! Recently used SSH connection references, newest first.
use super::endpoint::Endpoint;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const LIMIT: usize = 24;
const MAX_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Recent {
    Manual(Endpoint),
    Managed(String),
    OpenSsh(String),
}

impl Recent {
    fn parse(line: &str) -> Option<Self> {
        if let Some(name) = line.strip_prefix("tfm\t") {
            crate::settings::validate_profile_name(name).ok()?;
            Some(Self::Managed(name.into()))
        } else if let Some(alias) = line.strip_prefix("openssh\t") {
            super::config::alias_name(alias).then(|| Self::OpenSsh(alias.into()))
        } else {
            Endpoint::parse(line).map(Self::Manual)
        }
    }

    fn line(&self) -> String {
        match self {
            Self::Manual(endpoint) => endpoint.to_string(),
            Self::Managed(name) => format!("tfm\t{name}"),
            Self::OpenSsh(alias) => format!("openssh\t{alias}"),
        }
    }
}

pub(crate) enum Change {
    Use(Recent),
    Remove(Recent),
    Replace {
        original: Recent,
        replacement: Recent,
    },
    RenameManaged {
        original: String,
        replacement: String,
    },
}

#[derive(Default)]
pub(crate) struct History(Vec<Recent>);

impl History {
    pub(crate) fn entries(&self) -> &[Recent] {
        &self.0
    }

    pub(crate) fn record(&mut self, recent: Recent) {
        self.0.retain(|previous| previous != &recent);
        self.0.insert(0, recent);
        self.0.truncate(LIMIT);
    }

    fn apply(&mut self, change: Change) -> io::Result<()> {
        match change {
            Change::Use(recent) => self.record(recent),
            Change::Remove(recent) => self.0.retain(|previous| previous != &recent),
            Change::Replace {
                original,
                replacement,
            } => {
                if !self.replace(original, replacement)? {
                    return Err(io::Error::other(
                        "SSH history entry changed or was removed. Reopen SSH hosts to refresh.",
                    ));
                }
            }
            Change::RenameManaged {
                original,
                replacement,
            } => {
                self.replace(Recent::Managed(original), Recent::Managed(replacement))?;
            }
        }
        Ok(())
    }

    fn replace(&mut self, original: Recent, replacement: Recent) -> io::Result<bool> {
        let Some(index) = self.0.iter().position(|previous| *previous == original) else {
            return Ok(false);
        };
        if original != replacement {
            if self.0.contains(&replacement) {
                return Err(io::Error::other("That endpoint is already in SSH history"));
            }
            self.0[index] = replacement;
        }
        Ok(true)
    }

    pub(crate) fn load(path: &Path) -> io::Result<Self> {
        let Some(file) = super::files::read_without_links(path)? else {
            return Ok(Self::default());
        };
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("SSH history exceeds 128 KiB"));
        }
        let mut entries = Vec::new();
        for recent in text.lines().filter_map(Recent::parse) {
            if !entries.contains(&recent) {
                entries.push(recent);
            }
            if entries.len() == LIMIT {
                break;
            }
        }
        Ok(Self(entries))
    }

    pub(crate) fn change(path: &Path, change: Change) -> io::Result<Self> {
        let lock_path = path.with_extension("lock");
        let parent = lock_path
            .parent()
            .ok_or_else(|| io::Error::other("history has no directory"))?;
        fs::create_dir_all(parent)?;
        let lock = super::files::lock_file(&lock_path)?;
        with_lock(lock, || {
            let mut history = Self::load(path)?;
            history.apply(change)?;
            let text = history
                .0
                .iter()
                .map(Recent::line)
                .collect::<Vec<_>>()
                .join("\n");
            crate::settings::atomic_write(path, &(text + "\n"))?;
            Ok(history)
        })
    }
}

fn with_lock<T>(lock: fs::File, write: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    lock.try_lock().map_err(io::Error::other)?;
    let result = write();
    // A forked child can retain the descriptor until exec.
    let released = lock.unlock();
    result.and_then(|result| {
        released
            .map_err(|error| {
                io::Error::other(format!("SSH history saved, but unlocking failed: {error}"))
            })
            .map(|()| result)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_a_saved_host_updates_only_an_existing_recent_reference() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-history");
        let original = Recent::Managed("office".into());
        let unrelated = Recent::Managed("home".into());
        let updated = Recent::Managed("office-new".into());
        let rename = || Change::RenameManaged {
            original: "office".into(),
            replacement: "office-new".into(),
        };

        History::change(&path, Change::Use(unrelated.clone())).unwrap();
        assert_eq!(
            History::change(&path, rename()).unwrap().entries(),
            std::slice::from_ref(&unrelated)
        );
        History::change(&path, Change::Use(original)).unwrap();
        assert_eq!(
            History::change(&path, rename()).unwrap().entries(),
            [updated, unrelated]
        );
    }

    #[test]
    fn stale_history_edits_preserve_the_current_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-history");
        let recent = |host: &str| Recent::Manual(Endpoint::parse(host).unwrap());
        let original = recent("user@original");
        let newer = recent("user@newer");
        for edit in [
            Change::Remove(original.clone()),
            Change::Replace {
                original: original.clone(),
                replacement: newer.clone(),
            },
        ] {
            History::change(&path, Change::Use(original.clone())).unwrap();
            History::change(&path, edit).unwrap();
            let before = fs::read(&path).unwrap();
            for replacement in [original.clone(), recent("user@stale")] {
                let result = History::change(
                    &path,
                    Change::Replace {
                        original: original.clone(),
                        replacement,
                    },
                );
                assert!(matches!(result, Err(error) if error.to_string().contains("refresh")));
                assert_eq!(fs::read(&path).unwrap(), before);
            }
        }
        let before = fs::read(&path).unwrap();
        History::change(
            &path,
            Change::Replace {
                original: newer.clone(),
                replacement: newer,
            },
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
    }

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
        let result: io::Result<()> = with_lock(lock, || {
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
    fn history_round_trips_open_ssh_aliases_with_distinct_case() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ssh-history");
        let lower = Recent::OpenSsh("lab".into());
        let upper = Recent::OpenSsh("LAB".into());
        History::change(&path, Change::Use(lower.clone())).unwrap();
        History::change(&path, Change::Use(upper.clone())).unwrap();
        assert_eq!(History::load(&path).unwrap().entries(), [upper, lower]);
    }

    #[test]
    fn history_merges_normalizes_and_caps_without_credential_text() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("ssh-history");
        fs::write(&file, "alice:password@host\nalice@HOST\nalice@host:22\n").unwrap();
        for n in 0..LIMIT + 2 {
            History::change(
                &file,
                Change::Use(Recent::Manual(
                    Endpoint::parse(&format!("alice@server{n}")).unwrap(),
                )),
            )
            .unwrap();
        }
        History::change(
            &file,
            Change::Use(Recent::Manual(Endpoint::parse("alice@SERVER4:22").unwrap())),
        )
        .unwrap();
        let history = History::load(&file).unwrap();
        assert_eq!(history.entries().len(), LIMIT);
        assert_eq!(history.entries()[0].line(), "alice@server4:22");
        let text = fs::read_to_string(file).unwrap();
        assert_eq!(text.matches("alice@server4:22").count(), 1);
        assert!(!text.contains("password"));
        assert!(!text.contains("alice@server0:22"));
    }
}
