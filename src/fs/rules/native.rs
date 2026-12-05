use super::{Admin, Checkout, Reader, Rules, config, discover, load_checkout};
use std::{
    env, fs,
    future::Future,
    io,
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

struct Native<'a>(&'a IgnoreContext);

pub(in crate::fs) fn load(
    directory: &Path,
    context: &IgnoreContext,
) -> (Option<Rules>, Vec<String>) {
    match ready(native_rules(&mut Native(context), &directory.to_owned())) {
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
            read_regular(path, &metadata).map(|contents| Some(Admin::Pointer(contents)))
        }
    }

    async fn read(&mut self, path: &Self::Path, follow: bool) -> io::Result<Option<Vec<u8>>> {
        let Some(metadata) = optional(fs::symlink_metadata(path))? else {
            return Ok(None);
        };
        if metadata.is_symlink() {
            return if follow {
                read_regular(path, &fs::metadata(path)?).map(Some)
            } else {
                Ok(None)
            };
        }
        read_regular(path, &metadata).map(Some)
    }

    async fn globals(
        &mut self,
        root: &Self::Path,
        git: &Self::Path,
    ) -> io::Result<Vec<Self::Path>> {
        let discovered = self
            .0
            .discover_global
            .then(|| global_excludes(root, git))
            .flatten();
        Ok(discovered
            .into_iter()
            .chain(self.0.global_file.clone())
            .collect())
    }
}

fn read_regular(path: &Path, metadata: &fs::Metadata) -> io::Result<Vec<u8>> {
    if !metadata.is_file() {
        return Err(io::Error::other(format!(
            "Not a Git rule file: {}",
            path.display()
        )));
    }
    fs::read(path)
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

fn global_excludes(root: &Path, git: &Path) -> Option<PathBuf> {
    let home = env::home_dir();
    let xdg =
        env_path("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|path| path.join(".config")));
    let configs = [
        Some(git.join("config")),
        env_path("GIT_CONFIG_GLOBAL"),
        home.as_ref().map(|home| home.join(".gitconfig")),
        xdg.as_ref().map(|xdg| xdg.join("git/config")),
        env_path("GIT_CONFIG_SYSTEM").or_else(|| Some(PathBuf::from("/etc/gitconfig"))),
    ];
    configs
        .into_iter()
        .flatten()
        .find_map(|source| {
            let contents = fs::read(source).ok()?;
            let value = config::excludes_file(&contents)?;
            let path = native_path(&value).ok()?;
            match (path.strip_prefix("~"), &home) {
                (Ok(relative), Some(home)) => Some(home.join(relative)),
                _ => Some(root.join(path)),
            }
        })
        .or_else(|| xdg.map(|xdg| xdg.join("git/ignore")))
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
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
        let mut reader = Native(&IgnoreContext::isolated());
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
        let mut reader = Native(&IgnoreContext::isolated());
        assert_eq!(
            ready(repository(&mut reader, &path)).unwrap().unwrap().git,
            git
        );
        fs::create_dir(git.join("commondir")).unwrap();
        assert!(ready(repository(&mut reader, &path)).is_err());
    }
}
