use super::{Plan, Preview, Result, SftpPath, SftpPreviewEntry, SftpPreviewSource, safety};
use crate::{
    fs::{Entry, remote::same_named_entry},
    operations::{Operation, OperationPath, plan::invalid},
};
use russh_sftp::protocol::{FileAttributes, FileType, SftpString};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::oneshot;

mod trash;
pub(super) use trash::TrashInventory;
pub(in crate::operations) use trash::TrashPreparation;

// Match the native recursive preview depth limit.
const MAX_DEPTH: usize = 128;

pub(super) type Inventory = BTreeMap<Vec<u8>, Vec<SftpPreviewEntry>>;

impl Preview {
    pub(in crate::operations) async fn capture_sftp(
        plan: &Plan,
        session: &impl SftpPreviewSource,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        if plan.operation != Operation::Delete {
            return Err(invalid("SFTP deletion preview requires selected remote roots").into());
        }
        Self::capture_remote_inventory(plan, session, cancel).await
    }

    pub(in crate::operations) async fn capture_sftp_session(
        plan: &Plan,
        session: &crate::ssh::Session,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        scoped(session, cancel, async |wire| {
            Self::capture_sftp(plan, wire, cancel).await
        })
        .await?
    }

    async fn capture_remote_inventory(
        plan: &Plan,
        session: &impl SftpPreviewSource,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        plan.validate_sftp_mutation()?;
        let roots = destructive_roots(plan)?;
        Self::capture_roots(plan, &roots, session, cancel).await
    }

    async fn capture_roots(
        plan: &Plan,
        roots: &[(SftpPath, &Entry)],
        session: &impl SftpPreviewSource,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let mut inventory = Inventory::new();
        let mut counts = Counts::default();
        let mut scan = Scan {
            session,
            cancel,
            classify: safety::Failure::from,
        };
        for (root, approved) in roots {
            let entries = scan.root(root, Some((approved, plan.retrying))).await?;
            reject_reused_retry_paths(plan, &entries)?;
            for entry in &entries {
                counts.add(entry)?;
            }
            inventory.insert(root.as_bytes().to_vec(), entries);
        }
        crate::fs::check_cancelled(cancel)?;
        Ok(Self {
            files: counts.files,
            directories: counts.directories,
            bytes: counts.bytes,
            entries: Default::default(),
            parents: Vec::new(),
            remote: Some(Arc::new(inventory)),
            trash: None,
        })
    }

    /// The approved subtree in post-order, with the root last.
    pub(in crate::operations) fn sftp_entries(
        &self,
        root: &SftpPath,
    ) -> Option<&[SftpPreviewEntry]> {
        let entries = self.remote.as_ref()?.get(root.as_bytes())?;
        (entries.last()?.path == *root).then_some(entries.as_slice())
    }

    /// Compare the entire fresh subtree before the caller mutates its root.
    pub(in crate::operations) async fn validate_sftp_root(
        &self,
        root: &SftpPath,
        session: &impl SftpPreviewSource,
        cancel: &AtomicBool,
        classify: impl FnMut(io::Error) -> safety::Failure,
    ) -> Result<()> {
        let approved = self.sftp_entries(root).ok_or_else(|| {
            safety::changed(
                "SFTP root is missing from the approved preview; review a fresh preview",
            )
        })?;
        let mut remaining = approved.iter().rev();
        Scan {
            session,
            cancel,
            classify,
        }
        .visit_root(root, None, &mut |path, attributes, link_target| {
            let expected = remaining.next().ok_or_else(inventory_changed)?;
            if expected.path != *path
                || !same_named_entry(&expected.attributes, attributes)
                || expected.link_target.as_ref() != link_target
            {
                return Err(inventory_changed());
            }
            Ok(())
        })
        .await?;
        if remaining.next().is_some() {
            return Err(inventory_changed());
        }
        Ok(())
    }

    pub(in crate::operations) async fn validate_sftp_roots(
        &self,
        roots: &[SftpPath],
        session: &impl SftpPreviewSource,
        cancel: &AtomicBool,
        mut classify: impl FnMut(io::Error) -> safety::Failure,
    ) -> Result<()> {
        for root in roots {
            self.validate_sftp_root(root, session, cancel, &mut classify)
                .await?;
        }
        Ok(())
    }
}

pub(in crate::operations) async fn scoped<T>(
    session: &crate::ssh::Session,
    cancel: &AtomicBool,
    work: impl AsyncFnOnce(&russh_sftp::client::SftpSession) -> Result<T>,
) -> io::Result<Result<T>> {
    let (send, receive) = oneshot::channel();
    let visit = session.with_sftp_browse(Some(receive), async |wire| Ok(work(wire).await));
    tokio::pin!(visit);
    tokio::select! {
        biased;
        () = cancelled(cancel) => {
            let _ = send.send(());
            visit.await
        }
        result = &mut visit => result,
    }
}

fn inventory_changed() -> safety::Failure {
    safety::changed("SFTP subtree changed after preview; review a fresh preview")
}

fn reject_reused_retry_paths(plan: &Plan, entries: &[SftpPreviewEntry]) -> Result<()> {
    if plan.retrying
        && let Some(entry) = entries
            .iter()
            .find(|entry| plan.already_transferred(&OperationPath::Sftp(entry.path.clone())))
    {
        return Err(safety::changed(&format!(
            "Previously {} SFTP path is present again: {}. Start a new operation for fresh approval",
            if plan.operation == Operation::Trash {
                "trashed"
            } else {
                "deleted"
            },
            OperationPath::Sftp(entry.path.clone())
        )));
    }
    Ok(())
}

fn destructive_roots(plan: &Plan) -> Result<Vec<(SftpPath, &Entry)>> {
    if !matches!(plan.operation, Operation::Delete | Operation::Trash) || plan.operands.is_empty() {
        return Err(invalid("SFTP destructive preview requires selected remote roots").into());
    }
    let mut roots: Vec<(SftpPath, &Entry)> = Vec::with_capacity(plan.operands.len());
    for approved in &plan.operands {
        let OperationPath::Sftp(root) = plan.operation_source(approved)? else {
            return Err(invalid("SFTP destructive preview requires remote roots").into());
        };
        roots.push((root, approved));
    }
    roots.sort_unstable_by(|(a, _), (b, _)| a.component_order(b));
    if roots.windows(2).any(|pair| pair[0].0.overlaps(&pair[1].0)) {
        return Err(invalid("SFTP destructive preview has overlapping roots").into());
    }
    Ok(roots)
}

fn verify_approved(
    approved: &Entry,
    path: &SftpPath,
    attributes: &FileAttributes,
    retrying: bool,
) -> Result<()> {
    let observed = Entry::from_sftp_metadata(
        path.as_bytes().into(),
        path.filename().into(),
        attributes.clone(),
        0,
    );
    let contents = !retrying || !approved.may_recurse();
    if approved.approval_key(contents) != observed.approval_key(contents) {
        return Err(safety::changed(
            "Approved SFTP source changed before preview",
        ));
    }
    Ok(())
}

struct Scan<'a, T, F> {
    session: &'a T,
    cancel: &'a AtomicBool,
    classify: F,
}

type Visit<'a> = dyn FnMut(&SftpPath, &FileAttributes, Option<&SftpString>) -> Result<()> + 'a;

impl<T: SftpPreviewSource, F: FnMut(io::Error) -> safety::Failure> Scan<'_, T, F> {
    async fn root(
        &mut self,
        root: &SftpPath,
        approved: Option<(&Entry, bool)>,
    ) -> Result<Vec<SftpPreviewEntry>> {
        let mut entries = Vec::new();
        self.visit_root(root, approved, &mut |path, attributes, link_target| {
            entries.push(SftpPreviewEntry {
                path: path.clone(),
                attributes: attributes.clone(),
                link_target: link_target.cloned(),
            });
            Ok(())
        })
        .await?;
        // Visiting parent first and siblings in reverse preserves the deletion order.
        entries.reverse();
        Ok(entries)
    }

    async fn visit_root(
        &mut self,
        root: &SftpPath,
        approved: Option<(&Entry, bool)>,
        visit: &mut Visit<'_>,
    ) -> Result<()> {
        self.check_ancestors(root).await?;
        let attributes = self.approved_root(root, approved).await?;
        self.walk(root, attributes, 0, visit).await?;
        self.check_ancestors(root).await
    }

    async fn approved_root(
        &mut self,
        root: &SftpPath,
        approved: Option<(&Entry, bool)>,
    ) -> Result<FileAttributes> {
        let attributes = self.stat(root).await?;
        if let Some((entry, retrying)) = approved {
            verify_approved(entry, root, &attributes, retrying)?;
        }
        Ok(attributes)
    }

    async fn check_ancestors(&mut self, root: &SftpPath) -> Result<()> {
        let mut ancestors = Vec::new();
        let mut parent = root.parent();
        while let Some(path) = parent {
            parent = path.parent();
            ancestors.push(path);
        }
        for path in ancestors.iter().rev() {
            if self.stat(path).await?.file_type() != FileType::Dir {
                return Err(safety::changed(
                    "SFTP preview ancestor is no longer a directory",
                ));
            }
        }
        Ok(())
    }

    fn observation_error(&mut self, error: io::Error) -> safety::Failure {
        if error.kind() == io::ErrorKind::NotFound {
            safety::changed("SFTP preview entry disappeared")
        } else {
            (self.classify)(error)
        }
    }

    async fn stat(&mut self, path: &SftpPath) -> Result<FileAttributes> {
        crate::fs::check_cancelled(self.cancel)?;
        let attrs = self
            .session
            .lstat(path.as_bytes())
            .await
            .map_err(|error| self.observation_error(error))?;
        crate::fs::check_cancelled(self.cancel)?;
        Ok(attrs)
    }

    async fn walk(
        &mut self,
        path: &SftpPath,
        attributes: FileAttributes,
        depth: usize,
        visit: &mut Visit<'_>,
    ) -> Result<()> {
        let kind = attributes.file_type();
        let link_target = match kind {
            FileType::Symlink => Some(
                self.session
                    .readlink(path.as_bytes())
                    .await
                    .map_err(|error| self.observation_error(error))?,
            ),
            FileType::Dir | FileType::File => None,
            FileType::Other => {
                return Err(invalid("Unsupported or unclassified SFTP preview entry").into());
            }
        };
        visit(path, &attributes, link_target.as_ref())?;
        if kind == FileType::Dir {
            self.walk_children(path, depth, visit).await?;
        }
        if kind != FileType::File && !same_named_entry(&attributes, &self.stat(path).await?) {
            return Err(safety::changed("SFTP entry changed during preview"));
        }
        Ok(())
    }

    async fn walk_children(
        &mut self,
        path: &SftpPath,
        depth: usize,
        visit: &mut Visit<'_>,
    ) -> Result<()> {
        let (send, receive) = oneshot::channel();
        let listing = self.session.list(path.as_bytes(), Some(receive));
        tokio::pin!(listing);
        let children = tokio::select! {
            result = &mut listing => result,
            () = cancelled(self.cancel) => {
                let _ = send.send(());
                listing.await
            }
        }
        .map_err(|error| self.observation_error(error))?;
        crate::fs::check_cancelled(self.cancel)?;
        let children = child_paths(path, children)?;
        if !children.is_empty() && depth >= MAX_DEPTH {
            return Err(invalid("SFTP inventory exceeds the recursive preview depth limit").into());
        }
        for child in children.into_iter().rev() {
            let attributes = self.stat(&child).await?;
            Box::pin(self.walk(&child, attributes, depth + 1, visit)).await?;
        }
        Ok(())
    }
}

async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

fn child_paths(parent: &SftpPath, children: impl Iterator<Item = Entry>) -> Result<Vec<SftpPath>> {
    let mut paths = Vec::new();
    for child in children {
        let raw = child
            .remote
            .as_ref()
            .ok_or_else(|| invalid("Missing SFTP listing path"))?;
        if !matches!(raw.name.as_bytes(), b"." | b"..") {
            paths.push(parent.listed_child(raw)?);
        }
    }
    paths.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    if paths.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(invalid("SFTP preview listing contains a duplicate child").into());
    }
    Ok(paths)
}

#[derive(Default)]
struct Counts {
    files: u64,
    directories: u64,
    bytes: u64,
}

impl Counts {
    fn add(&mut self, entry: &SftpPreviewEntry) -> Result<()> {
        if entry.attributes.file_type() == FileType::Dir {
            self.directories = self
                .directories
                .checked_add(1)
                .ok_or_else(|| invalid("Directory count overflow"))?;
        } else {
            self.files = self
                .files
                .checked_add(1)
                .ok_or_else(|| invalid("File count overflow"))?;
            let bytes = leaf_size(entry)?;
            self.bytes = self
                .bytes
                .checked_add(bytes)
                .ok_or_else(|| invalid("Size overflow"))?;
        }
        Ok(())
    }
}

fn leaf_size(entry: &SftpPreviewEntry) -> Result<u64> {
    if let Some(bytes) = entry.attributes.size {
        return Ok(bytes);
    }
    entry
        .link_target
        .as_ref()
        .map(|target| target.as_bytes().len() as u64)
        .ok_or_else(|| invalid("SFTP preview requires the file size").into())
}

#[cfg(test)]
mod tests;
