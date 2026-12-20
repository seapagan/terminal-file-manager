use super::*;
use crate::{
    fs::Entry,
    operations::{Operation, mounts::Mounts, safety},
};

pub(super) fn capture(entry: &Entry) -> io::Result<HashSet<(u64, u64)>> {
    safety::revalidate(entry, false).map_err(|error| io::Error::other(error.detail))?;
    if !entry.may_recurse() {
        return entry
            .identity
            .as_ref()
            .and_then(|id| id.object)
            .map(|object| HashSet::from([object]))
            .ok_or_else(|| invalid("Native alias identity unavailable"));
    }
    directory(entry)
}

fn directory(entry: &Entry) -> io::Result<HashSet<(u64, u64)>> {
    #[cfg(test)]
    DIRECTORY_SCANS.with(|count| count.set(count.get() + 1));
    let guard = safety::Parents::capture(entry.local_path())
        .map_err(|error| io::Error::other(error.detail))?;
    #[cfg(target_os = "linux")]
    let root = super::namespace(entry.local_path())?;
    #[cfg(target_os = "linux")]
    let namespace = inventory_mounts(&root)?;
    let mounts = Mounts::capture(Operation::Delete)?;
    let mut objects = HashSet::new();
    scan(
        &crate::fs::inspect(entry.local_path()),
        &mut objects,
        &mounts,
        0,
    )?;
    guard
        .validate()
        .map_err(|error| io::Error::other(error.detail))?;
    #[cfg(target_os = "linux")]
    if inventory_mounts(&root)? != namespace {
        return Err(invalid("Mount namespace changed during alias inventory"));
    }
    Ok(objects)
}

#[cfg(test)]
thread_local! {
    pub(in crate::operations) static DIRECTORY_SCANS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(target_os = "linux")]
fn inventory_mounts(root: &Path) -> io::Result<std::collections::BTreeSet<Vec<u8>>> {
    super::super::mounts::inventory_mounts(&std::fs::read("/proc/self/mountinfo")?, root)
}

fn scan(
    entry: &Entry,
    objects: &mut HashSet<(u64, u64)>,
    mounts: &Mounts,
    depth: usize,
) -> io::Result<()> {
    if depth > 128 {
        return Err(invalid("Alias inventory exceeds the traversal boundary"));
    }
    mounts
        .reject(entry)
        .map_err(|error| io::Error::other(error.detail))?;
    let object = entry
        .identity
        .as_ref()
        .and_then(|id| id.object)
        .ok_or_else(|| invalid("Native alias identity unavailable"))?;
    if !objects.insert(object) && entry.may_recurse() {
        return Err(invalid(
            "Repeated directory identity; alias inventory uncertain",
        ));
    }
    if entry.may_recurse() {
        children(entry, objects, mounts, depth)?;
    }
    safety::revalidate(entry, true).map_err(|error| io::Error::other(error.detail))
}

fn children(
    entry: &Entry,
    objects: &mut HashSet<(u64, u64)>,
    mounts: &Mounts,
    depth: usize,
) -> io::Result<()> {
    for child in std::fs::read_dir(entry.local_path())? {
        scan(
            &crate::fs::inspect(&child?.path()),
            objects,
            mounts,
            depth + 1,
        )?;
    }
    Ok(())
}

pub(super) fn blocked_native_tree(coordinator: &Coordinator, plan: &Plan) -> bool {
    if coordinator.claims.is_empty() {
        return false;
    }
    let write = plan.operation != Operation::Copy;
    plan.operands
        .iter()
        .filter(|entry| entry.may_recurse())
        .filter_map(crate::fs::Entry::native_path)
        .filter_map(|path| namespace(path).ok())
        .any(|path| {
            coordinator
                .claims
                .values()
                .flat_map(|(claims, _)| claims)
                .any(|held| {
                    matches!(held, Claim::Native(held) if (write || held.write)
                    && (path.starts_with(&held.path) || held.path.starts_with(&path)))
                })
        })
}
