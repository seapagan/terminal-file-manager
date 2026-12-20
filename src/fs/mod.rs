//! Read-only local filesystem snapshots. Native paths never come from display text.

mod platform;
mod refresh;
pub(crate) use refresh::refresh_metadata;
pub(crate) mod rules;
mod totals;
#[cfg(windows)]
mod windows_native;

pub use rules::IgnoreContext;
pub(crate) mod remote;
pub(crate) use remote::RemoteEntry;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
pub use totals::{Totals, totals};

const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

pub(crate) fn win32_name_error(text: &str) -> Option<&'static str> {
    if matches!(text, "" | "." | "..") || text.contains(['/', '\\', '\0']) {
        return Some("Enter one Windows file name without path separators, NUL, or dot components");
    }
    if text.ends_with(['.', ' ']) {
        return Some("Windows file names cannot end with a dot or space");
    }
    if text.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c)) {
        return Some("Windows file names cannot contain control characters or < > : \" | ? *");
    }
    if ["CONIN$", "CONOUT$"]
        .iter()
        .any(|name| text.eq_ignore_ascii_case(name))
    {
        return Some("Choose another file name; this is a reserved Windows device name");
    }
    let stem = text
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        return Some("Choose another file name; this is a reserved Windows device name");
    }
    None
}

/// No-follow classification; links may be entered but never recursively scanned.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EntryKind {
    Directory,
    File,
    Link,
    Junction,
    ReparsePoint,
    Socket,
    Fifo,
    Device,
    Unknown,
}

/// Available native object identity and freshness evidence.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Identity {
    pub object: Option<(u64, u64)>,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub length: u64,
}

/// Cached entry metadata. Missing fields are unavailable, never invented.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub path: Option<PathBuf>,
    pub name: OsString,
    pub(crate) remote: Option<RemoteEntry>,
    pub kind: EntryKind,
    pub identity: Option<Identity>,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    #[cfg(unix)]
    pub attributes: String,
    /// Full no-follow Windows attribute bits; absent on Unix or metadata failure.
    pub windows_attributes: Option<u32>,
    pub mode: Option<u32>,
    pub owner: Option<crate::owner::Ownership>,
    /// Windows has an owner SID, with no Unix-style owning group.
    #[cfg(windows)]
    pub windows_owner: crate::owner::windows::Ownership,
    pub hidden: bool,
    pub executable: bool,
    pub enterable: bool,
    pub link_target: Option<PathBuf>,
    pub ignored: Option<bool>,
    pub error: Option<String>,
}

impl Entry {
    /// Native operand, absent for SFTP rows.
    pub fn native_path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    /// A path for code operating exclusively on native entries.
    pub fn local_path(&self) -> &PathBuf {
        self.native_path().expect("native entry")
    }
    /// Full SFTP path bytes for a remote entry.
    pub fn remote_path(&self) -> Option<&[u8]> {
        self.remote.as_ref().map(|entry| entry.path.as_bytes())
    }

    /// Filename bytes for a remote entry, independent of its display name.
    pub fn remote_name(&self) -> Option<&[u8]> {
        self.remote.as_ref().map(|entry| entry.name.as_bytes())
    }

    /// Windows account resolution and access-time sampling do not change count inputs.
    pub(crate) fn same_count_inputs(mut self, fresh: &Self) -> bool {
        self.accessed = fresh.accessed;
        #[cfg(windows)]
        {
            self.windows_owner = fresh.windows_owner.clone();
        }
        self.identity.is_some() && self.error.is_none() && self == *fresh
    }

    /// Native attribute text from cached metadata, without filesystem access.
    pub fn native_attributes(&self) -> std::borrow::Cow<'_, str> {
        #[cfg(unix)]
        {
            std::borrow::Cow::Borrowed(&self.attributes)
        }
        #[cfg(windows)]
        {
            std::borrow::Cow::Owned(
                self.windows_attributes
                    .map_or_else(String::new, |bits| format!("0x{bits:08x}")),
            )
        }
    }

    /// Cached Windows System attribute; this is not an access-rights check.
    pub fn is_system(&self) -> bool {
        self.windows_attributes
            .is_some_and(|bits| bits & FILE_ATTRIBUTE_SYSTEM != 0)
    }

    /// Format cached account data without resolving accounts on the render thread.
    pub fn owner_display(&self, mode: crate::owner::OwnerDisplay) -> String {
        if let Some(remote) = &self.remote {
            return remote.owner_display();
        }
        #[cfg(windows)]
        if self.owner.is_none() {
            return self.windows_owner.display(mode);
        }
        self.owner
            .as_ref()
            .map_or_else(|| "unavailable".into(), |owner| owner.display(mode))
    }

    /// Recursive inspection never follows links or reparse points.
    pub fn may_recurse(&self) -> bool {
        self.kind == EntryKind::Directory
    }
}

/// One atomic directory result, with explicit partial/ignore errors.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Physical directory identity for later mutation approvals; absent if unresolved/changed.
    pub directory: Option<Box<Entry>>,
    /// Bracketed no-follow identity of the lexical entry, for parent focus only.
    pub entry_identity: Option<Identity>,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
}

/// Read a directory without opening file contents or mutating user data.
///
/// # Errors
/// Returns the selected directory's error, or Interrupted on cancellation.
pub fn list(path: &Path, context: &IgnoreContext, cancelled: &AtomicBool) -> io::Result<Snapshot> {
    check_cancelled(cancelled)?;
    let mut owners = crate::owner::Cache::default();
    let initial_directory = directory_identity(path, &mut owners);
    let initial_entry = inspect_no_follow(path, None);
    let directory = fs::read_dir(path)?;
    check_cancelled(cancelled)?;
    let (rules, mut errors) = rules::load(path, context);
    let mut entries = Vec::new();
    for item in directory {
        check_cancelled(cancelled)?;
        match item {
            Ok(item) => entries.push(inspect_with_cache(&item.path(), &mut owners)),
            Err(error) => errors.push(error.to_string()),
        }
    }
    let mut rule_path = Vec::new();
    for entry in &mut entries {
        check_cancelled(cancelled)?;
        entry.ignored = rules.as_ref().map(|rules| {
            rules.ignored(
                entry.name.as_encoded_bytes(),
                entry.may_recurse(),
                &mut rule_path,
            )
        });
    }
    check_cancelled(cancelled)?;
    let directory = verified_directory(initial_directory, directory_identity(path, &mut owners));
    let entry_identity =
        verified_directory(Some(initial_entry), Some(inspect_no_follow(path, None)))
            .and_then(|entry| entry.identity);
    Ok(Snapshot {
        directory,
        entry_identity,
        path: path.to_path_buf(),
        entries,
        errors,
    })
}

fn verified_directory(before: Option<Entry>, after: Option<Entry>) -> Option<Box<Entry>> {
    before.zip(after).and_then(|(before, after)| {
        (before.path == after.path
            && before
                .identity
                .as_ref()
                .zip(after.identity.as_ref())
                .is_some_and(|(old, new)| {
                    old.object.is_some() && old.object == new.object && old.created == new.created
                }))
        .then_some(Box::new(before))
    })
}

fn directory_identity(path: &Path, owners: &mut crate::owner::Cache) -> Option<Entry> {
    let canonical = fs::canonicalize(path).ok()?;
    let entry = inspect_no_follow(&canonical, Some(owners));
    (entry.kind == EntryKind::Directory
        && entry.identity.as_ref().and_then(|id| id.object).is_some())
    .then_some(entry)
}

pub(crate) fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "inspection cancelled",
        ))
    } else {
        Ok(())
    }
}

/// Inspect an entry itself, retaining broken links and metadata errors.
pub fn inspect(path: &Path) -> Entry {
    inspect_with_cache(path, &mut crate::owner::Cache::default())
}

/// Inspect no-follow kind and identity without account resolution or link-target reads.
/// Intended for background identity revalidation, not presentation metadata.
pub fn inspect_identity(path: &Path) -> Entry {
    inspect_no_follow(path, None)
}

fn inspect_with_cache(path: &Path, owners: &mut crate::owner::Cache) -> Entry {
    let mut entry = inspect_no_follow(path, Some(owners));
    if matches!(entry.kind, EntryKind::Link | EntryKind::Junction) {
        entry.link_target = fs::read_link(entry.local_path()).ok();
        match fs::metadata(entry.local_path()) {
            Ok(target) => entry.enterable = target.is_dir(),
            Err(error) => {
                entry.enterable = false;
                entry.error = Some(error.to_string());
            }
        }
    }
    entry
}

// Totals share no-follow classification and diagnostics without resolving accounts.
fn inspect_no_follow(path: &Path, owners: Option<&mut crate::owner::Cache>) -> Entry {
    let mut entry = Entry {
        path: Some(path.to_path_buf()),
        name: path.file_name().unwrap_or(path.as_os_str()).to_owned(),
        remote: None,
        kind: EntryKind::Unknown,
        identity: None,
        size: None,
        modified: None,
        created: None,
        accessed: None,
        #[cfg(unix)]
        attributes: String::new(),
        windows_attributes: None,
        mode: None,
        owner: None,
        #[cfg(windows)]
        windows_owner: crate::owner::windows::Ownership::Pending,
        hidden: false,
        executable: false,
        enterable: false,
        link_target: None,
        ignored: None,
        error: None,
    };
    match fs::symlink_metadata(path) {
        Ok(metadata) => fill(&mut entry, &metadata, owners),
        Err(error) => {
            #[cfg(windows)]
            {
                entry.windows_owner =
                    crate::owner::windows::Ownership::Unavailable(error.to_string());
            }
            entry.error = Some(error.to_string());
        }
    }
    entry
}

fn fill(entry: &mut Entry, metadata: &Metadata, owners: Option<&mut crate::owner::Cache>) {
    entry.kind = platform::kind(entry.local_path(), metadata).unwrap_or_else(|error| {
        entry.error = Some(error.to_string());
        EntryKind::ReparsePoint
    });
    entry.hidden = platform::hidden(&entry.name, metadata);
    entry.executable = platform::executable(metadata);
    #[cfg(unix)]
    {
        entry.attributes = platform::attributes(metadata);
    }
    entry.windows_attributes = platform::windows_attributes(metadata);
    entry.mode = platform::mode(metadata);
    entry.owner = owners.and_then(|owners| platform::owner(metadata, owners));
    entry.size = Some(metadata.len());
    entry.modified = metadata.modified().ok();
    entry.created = metadata.created().ok();
    entry.accessed = metadata.accessed().ok();
    entry.identity = Some(Identity {
        object: platform::object(entry.local_path(), metadata).unwrap_or_else(|error| {
            entry.error = Some(error.to_string());
            None
        }),
        created: entry.created,
        modified: entry.modified,
        length: metadata.len(),
    });
    #[cfg(windows)]
    if entry
        .identity
        .as_ref()
        .and_then(|identity| identity.object)
        .is_none()
    {
        entry.windows_owner = crate::owner::windows::Ownership::Unavailable(
            entry
                .error
                .clone()
                .unwrap_or_else(|| "Native identity unavailable".into()),
        );
    }
    entry.enterable = metadata.is_dir();
    if entry.kind == EntryKind::ReparsePoint {
        entry.enterable = false;
        entry
            .error
            .get_or_insert_with(|| "Unsupported reparse point; navigation disabled".into());
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use std::time::Duration;

    fn before_after() -> (Entry, Entry) {
        let root = tempfile::tempdir().unwrap();
        let mut entry =
            directory_identity(root.path(), &mut crate::owner::Cache::default()).unwrap();
        entry.created = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
        entry.identity.as_mut().unwrap().created = entry.created;
        (entry.clone(), entry)
    }

    #[test]
    fn recycled_directory_object_id_with_new_creation_stamp_is_not_verified() {
        let (before, mut after) = before_after();
        after.created = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(2));
        after.identity.as_mut().unwrap().created = after.created;
        assert!(verified_directory(Some(before), Some(after)).is_none());
    }

    #[test]
    fn directory_activity_during_enumeration_keeps_unchanged_object_evidence() {
        let (before, mut after) = before_after();
        let identity = after.identity.as_mut().unwrap();
        identity.length += 1;
        identity.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(3));
        after.size = Some(identity.length);
        after.modified = identity.modified;
        assert!(verified_directory(Some(before), Some(after)).is_some());
    }
}
