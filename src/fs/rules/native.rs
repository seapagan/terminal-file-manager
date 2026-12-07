mod config;

use super::{Admin, Checkout, Reader, Rules, discover, load_checkout};
use std::{
    fs::{self, File, OpenOptions},
    future::Future,
    io::{self, Read},
    path::{Path, PathBuf},
    task::{Context, Poll, Waker},
};

/// Explicit global-rule input for isolated tests; production may discover Git config.
#[derive(Clone, Debug)]
pub struct IgnoreContext {
    pub global_file: Option<PathBuf>,
    pub discover_global: bool,
}

impl IgnoreContext {
    /// Do not consult the developer's home or Git configuration.
    pub fn isolated() -> Self {
        Self {
            global_file: None,
            discover_global: false,
        }
    }
}

impl Default for IgnoreContext {
    fn default() -> Self {
        Self {
            global_file: None,
            discover_global: true,
        }
    }
}

// Bound reads before regex compilation. Marker and config files have smaller
// budgets because they should contain paths and settings, not ignore patterns.
const RULE_BYTES: usize = 10 * 1024 * 1024;
const CONFIG_BYTES: usize = 1024 * 1024;
const MARKER_BYTES: usize = 64 * 1024;
const DISCOVERY_BYTES: usize = 32 * 1024 * 1024;

struct ReadBudget {
    remaining: usize,
}

impl Default for ReadBudget {
    fn default() -> Self {
        Self {
            remaining: DISCOVERY_BYTES,
        }
    }
}

struct Native<'a> {
    context: &'a IgnoreContext,
    budget: ReadBudget,
}

impl<'a> Native<'a> {
    fn new(context: &'a IgnoreContext) -> Self {
        Self {
            context,
            budget: ReadBudget::default(),
        }
    }

    fn read_file(
        &mut self,
        path: &Path,
        follow: bool,
        limit: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        let Some(metadata) = optional(fs::symlink_metadata(path))? else {
            return Ok(None);
        };
        if metadata.is_symlink() {
            return if follow {
                read_regular(path, &fs::metadata(path)?, limit, &mut self.budget, true).map(Some)
            } else {
                Ok(None)
            };
        }
        read_regular(path, &metadata, limit, &mut self.budget, follow).map(Some)
    }
}

pub(in crate::fs) fn load(
    directory: &Path,
    context: &IgnoreContext,
) -> (Option<Rules>, Vec<String>) {
    // Classify relative to Git's physical checkout while the browser keeps its lexical path.
    let rules = fs::canonicalize(directory)
        .and_then(|physical| ready(native_rules(&mut Native::new(context), &physical)));
    match rules {
        Ok(rules) => (Some(rules), Vec::new()),
        Err(error) => (None, vec![format!("Git ignore status unknown: {error}")]),
    }
}

async fn native_rules(reader: &mut Native<'_>, directory: &PathBuf) -> io::Result<Rules> {
    match repository(reader, directory).await? {
        Some(checkout) => load_checkout(reader, directory, &checkout).await,
        None => Ok(Rules::default()),
    }
}

async fn repository(
    reader: &mut Native<'_>,
    directory: &PathBuf,
) -> io::Result<Option<Checkout<PathBuf>>> {
    discover(reader, directory, usize::MAX).await
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    // The native reader completes each operation on the existing filesystem worker.
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => unreachable!("native Git rule reads are synchronous"),
    }
}

impl Reader for Native<'_> {
    type Path = PathBuf;

    fn parent(path: &Self::Path) -> Option<Self::Path> {
        path.parent().map(Path::to_owned)
    }

    fn join(path: &Self::Path, part: &[u8]) -> io::Result<Self::Path> {
        Ok(path.join(native_path(part)?))
    }

    fn relative(path: &Self::Path, root: &Self::Path) -> io::Result<Vec<u8>> {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        let mut result = Vec::new();
        for component in relative.components() {
            if !result.is_empty() {
                result.push(b'/');
            }
            result.extend_from_slice(component.as_os_str().as_encoded_bytes());
        }
        Ok(result)
    }

    async fn admin(&mut self, path: &Self::Path) -> io::Result<Option<Admin>> {
        let Some(metadata) = optional(fs::symlink_metadata(path))? else {
            return Ok(None);
        };
        let metadata = if metadata.is_symlink() {
            fs::metadata(path)?
        } else {
            metadata
        };
        if metadata.is_dir() {
            Ok(Some(Admin::Directory))
        } else {
            read_regular(path, &metadata, MARKER_BYTES, &mut self.budget, true)
                .map(|contents| Some(Admin::Pointer(contents)))
        }
    }

    async fn read(&mut self, path: &Self::Path, follow: bool) -> io::Result<Option<Vec<u8>>> {
        self.read_file(path, follow, RULE_BYTES)
    }

    async fn read_marker(&mut self, path: &Self::Path) -> io::Result<Option<Vec<u8>>> {
        self.read_file(path, true, MARKER_BYTES)
    }

    async fn globals(
        &mut self,
        root: &Self::Path,
        git: &Self::Path,
    ) -> io::Result<Vec<Self::Path>> {
        let discovered = self
            .context
            .discover_global
            .then(|| config::global_excludes(root, git, &mut self.budget))
            .transpose()?
            .flatten();
        Ok(discovered
            .into_iter()
            .chain(self.context.global_file.clone())
            .collect())
    }
}

fn read_regular(
    path: &Path,
    metadata: &fs::Metadata,
    limit: usize,
    budget: &mut ReadBudget,
    follow: bool,
) -> io::Result<Vec<u8>> {
    if !metadata.is_file() {
        return Err(io::Error::other(format!(
            "Not a Git rule file: {}",
            path.display()
        )));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A replacement by a FIFO must not hang the filesystem worker.
        let no_follow = if follow { 0 } else { nix::libc::O_NOFOLLOW };
        options.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOCTTY | no_follow);
    }
    #[cfg(windows)]
    if !follow {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    read_opened(file, path, limit, budget, follow)
}

fn read_opened(
    file: File,
    path: &Path,
    limit: usize,
    budget: &mut ReadBudget,
    follow: bool,
) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    #[cfg(not(windows))]
    let _ = follow;
    #[cfg(windows)]
    if !follow {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(io::Error::other("Git rule file became a reparse point"));
        }
    }
    if !metadata.is_file() {
        return Err(io::Error::other(format!(
            "Not a Git rule file: {}",
            path.display()
        )));
    }
    let allowed = limit.min(budget.remaining);
    let aggregate = budget.remaining < limit;
    read_bounded(file, path, metadata.len(), allowed, aggregate, budget)
}

fn read_bounded(
    file: File,
    path: &Path,
    size: u64,
    allowed: usize,
    aggregate: bool,
    budget: &mut ReadBudget,
) -> io::Result<Vec<u8>> {
    if size > allowed as u64 {
        return Err(limit_error(path, allowed, aggregate));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take((allowed + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > allowed {
        return Err(limit_error(path, allowed, aggregate));
    }
    budget.remaining -= bytes.len();
    Ok(bytes)
}

fn limit_error(path: &Path, limit: usize, aggregate: bool) -> io::Error {
    let size = if limit >= 1024 * 1024 && limit.is_multiple_of(1024 * 1024) {
        format!("{} MiB", limit / (1024 * 1024))
    } else if limit >= 1024 && limit.is_multiple_of(1024) {
        format!("{} KiB", limit / 1024)
    } else {
        format!("{limit} bytes")
    };
    let scope = if aggregate {
        "aggregate discovery"
    } else {
        "source"
    };
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Git {scope} read exceeds {size}: {}", path.display()),
    )
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn native_path(bytes: &[u8]) -> io::Result<&Path> {
    use std::os::unix::ffi::OsStrExt;
    Ok(Path::new(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn native_path(bytes: &[u8]) -> io::Result<&Path> {
    std::str::from_utf8(bytes)
        .map(Path::new)
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_nested_git_pointer_never_falls_back_to_an_ancestor_repository() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let context = IgnoreContext::isolated();
        let mut reader = Native::new(&context);
        let checkout = ready(repository(&mut reader, &nested)).unwrap().unwrap();
        assert_eq!(checkout.git, root.path().join(".git"));
        assert_eq!(checkout.root, root.path());
        fs::write(nested.join(".git"), "invalid pointer").unwrap();
        assert_eq!(
            ready(repository(&mut reader, &nested))
                .err()
                .unwrap()
                .to_string(),
            "invalid .git file"
        );
    }

    #[test]
    fn an_existing_invalid_commondir_is_an_error_rather_than_missing_metadata() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join(".git");
        fs::create_dir(&git).unwrap();
        let path = root.path().to_owned();
        let context = IgnoreContext::isolated();
        let mut reader = Native::new(&context);
        assert_eq!(
            ready(repository(&mut reader, &path)).unwrap().unwrap().git,
            git
        );
        fs::create_dir(git.join("commondir")).unwrap();
        assert!(ready(repository(&mut reader, &path)).is_err());
    }

    #[test]
    fn oversized_rule_and_repository_config_are_unknown_before_compilation() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join(".git");
        fs::create_dir(&git).unwrap();
        let rule = root.path().join(".gitignore");
        fs::write(&rule, vec![b'#'; 10 * 1024 * 1024 + 1]).unwrap();
        let (rules, warnings) = load(root.path(), &IgnoreContext::isolated());
        assert!(rules.is_none());
        assert!(warnings[0].contains("10 MiB"), "{warnings:?}");

        fs::remove_file(rule).unwrap();
        let config = git.join("config");
        fs::write(&config, vec![b'#'; 1024 * 1024 + 1]).unwrap();
        let error = read_regular(
            &config,
            &fs::metadata(&config).unwrap(),
            CONFIG_BYTES,
            &mut ReadBudget::default(),
            true,
        )
        .unwrap_err();
        assert!(error.to_string().contains("1 MiB"), "{error}");
    }

    #[test]
    fn oversized_git_pattern_reports_unknown_before_regex_preparation_grows() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        fs::write(root.path().join(".gitignore"), vec![b'a'; 64 * 1024 + 1]).unwrap();
        let (rules, warnings) = load(root.path(), &IgnoreContext::isolated());
        assert!(rules.is_none());
        assert!(warnings[0].contains("Git rule preparation"), "{warnings:?}");
    }

    #[test]
    fn marker_and_global_excludes_sources_use_their_own_limits() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join(".git");
        fs::write(&git, vec![b'x'; MARKER_BYTES + 1]).unwrap();
        let (rules, warnings) = load(root.path(), &IgnoreContext::isolated());
        assert!(rules.is_none());
        assert!(warnings[0].contains("64 KiB"), "{warnings:?}");

        fs::remove_file(&git).unwrap();
        fs::create_dir(&git).unwrap();
        fs::write(git.join("commondir"), vec![b'x'; MARKER_BYTES + 1]).unwrap();
        let (rules, warnings) = load(root.path(), &IgnoreContext::isolated());
        assert!(rules.is_none());
        assert!(warnings[0].contains("64 KiB"), "{warnings:?}");

        fs::remove_file(git.join("commondir")).unwrap();
        let global = root.path().join("global-ignore");
        fs::write(&global, vec![b'#'; RULE_BYTES + 1]).unwrap();
        let context = IgnoreContext {
            global_file: Some(global),
            discover_global: false,
        };
        let (rules, warnings) = load(root.path(), &context);
        assert!(rules.is_none());
        assert!(warnings[0].contains("10 MiB"), "{warnings:?}");
    }

    #[test]
    fn aggregate_budget_and_growth_are_bounded_on_the_open_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("rules");
        fs::write(&path, b"abcd").unwrap();
        let metadata = fs::metadata(&path).unwrap();
        let mut budget = ReadBudget { remaining: 6 };
        assert_eq!(
            read_regular(&path, &metadata, 10, &mut budget, true).unwrap(),
            b"abcd"
        );
        assert_eq!(budget.remaining, 2);
        let error = read_regular(&path, &metadata, 10, &mut budget, true).unwrap_err();
        assert!(error.to_string().contains("aggregate discovery"));

        let opened = File::open(&path).unwrap();
        fs::write(&path, b"abcde").unwrap();
        let error =
            read_bounded(opened, &path, 4, 4, false, &mut ReadBudget::default()).unwrap_err();
        assert!(error.to_string().contains("4 bytes"));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_replacing_a_checked_rule_path_cannot_block_or_be_read() {
        use nix::{sys::stat::Mode, unistd::mkfifo};
        use std::{sync::mpsc, time::Duration};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".gitignore");
        fs::write(&path, "old rule").unwrap();
        let metadata = fs::metadata(&path).unwrap();
        fs::remove_file(&path).unwrap();
        mkfifo(&path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        let (sent, received) = mpsc::channel();
        std::thread::spawn(move || {
            let result = read_regular(
                &path,
                &metadata,
                RULE_BYTES,
                &mut ReadBudget::default(),
                false,
            );
            sent.send(result).unwrap();
        });
        let error = received
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[cfg(unix)]
    #[test]
    fn a_rule_symlink_still_reads_its_regular_target() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("actual-rules");
        let link = root.path().join(".gitignore");
        fs::write(&target, b"ignored\n").unwrap();
        symlink(&target, &link).unwrap();
        let context = IgnoreContext::isolated();
        let mut reader = Native::new(&context);
        assert_eq!(
            ready(reader.read(&link, true)).unwrap(),
            Some(b"ignored\n".to_vec())
        );
        assert_eq!(ready(reader.read(&link, false)).unwrap(), None);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_symlink_replacing_a_checked_gitignore_is_not_followed() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;

        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("outside-rules");
        let path = root.path().join(".gitignore");
        fs::write(&target, b"outside-rule\n").unwrap();
        fs::write(&path, b"original-rule\n").unwrap();
        let checked = fs::symlink_metadata(&path).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        assert!(
            read_regular(
                &path,
                &checked,
                RULE_BYTES,
                &mut ReadBudget::default(),
                false
            )
            .is_err()
        );
        assert_eq!(
            read_regular(
                &path,
                &checked,
                RULE_BYTES,
                &mut ReadBudget::default(),
                true
            )
            .unwrap(),
            b"outside-rule\n"
        );
    }
}
