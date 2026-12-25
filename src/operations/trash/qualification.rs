//! Read-only placement evidence and setup policy for Freedesktop SFTP Trash.
use crate::{
    fs::remote::same_named_entry,
    operations::SftpPath,
    ssh::{
        Session,
        capabilities::trash::{self, Environment, View},
    },
};
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{FileAttributes, FileType, SftpString, StatusCode},
};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, atomic::AtomicBool},
};

mod mounts;
mod placement;
use mounts::{Mount, Mounts};
use placement::{Directory, DirectoryAttrs, Placement};

#[derive(Clone, Debug)]
pub(in crate::operations) struct Store {
    pub(in crate::operations) root: SftpPath,
    pub(in crate::operations) files: SftpPath,
    pub(in crate::operations) info: SftpPath,
    pub(in crate::operations) original: Vec<u8>,
    pub(in crate::operations) missing: Vec<SftpPath>,
    pub(in crate::operations) owner_uid: u32,
    pub(in crate::operations) offset: time::UtcOffset,
    source: SftpPath,
    source_attrs: FileAttributes,
    link_target: Option<SftpString>,
    passport: Arc<Passport>,
    source_mount: Arc<Mount>,
    paths: Vec<Directory>,
}

#[derive(Clone, Debug)]
pub(in crate::operations) struct ApprovedTrash {
    pub(in crate::operations) source: SftpPath,
    pub(in crate::operations) payload: SftpPath,
    pub(in crate::operations) info: SftpPath,
    pub(in crate::operations) store: Store,
}

#[derive(Clone, Debug)]
struct Passport {
    mount_namespace: Vec<u8>,
    user_namespace: Vec<u8>,
    root: Arc<Mount>,
}

/// Evidence shared by the roots of one preview on an authenticated session.
pub(in crate::operations) struct Namespace {
    passport: Arc<Passport>,
    uid: u32,
    exec_mounts: Mounts,
    mounts: Mounts,
    directories: HashMap<Vec<u8>, Option<DirectoryAttrs>>,
}

impl Namespace {
    pub(in crate::operations) async fn capture(
        session: &Session,
        exec: &Environment,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        let view = session
            .trash_read(cancel, async |raw| sftp_view(raw).await)
            .await?;
        let exec_mounts = Mounts::parse(&exec.view.mounts)?;
        let mounts = Mounts::parse(&view.mounts)?;
        verify_mapping(&exec.view, &view, &exec_mounts, &mounts)?;
        Ok(Self {
            passport: Arc::new(Passport {
                mount_namespace: view.mount_namespace,
                user_namespace: view.user_namespace,
                root: mounts.at(b"/")?.clone(),
            }),
            uid: view.uid,
            exec_mounts,
            mounts,
            directories: HashMap::new(),
        })
    }

    pub(in crate::operations) async fn qualify(
        &mut self,
        session: &Session,
        source: &SftpPath,
        environment: &Environment,
        cancel: &AtomicBool,
    ) -> io::Result<Store> {
        session
            .trash_read(cancel, async |raw| {
                self.discover_store(raw, source, environment).await
            })
            .await
    }
}

#[cfg(test)]
pub(in crate::operations) async fn qualify(
    session: &Session,
    source: &SftpPath,
    environment: &Environment,
    cancel: &AtomicBool,
) -> io::Result<Store> {
    Namespace::capture(session, environment, cancel)
        .await?
        .qualify(session, source, environment, cancel)
        .await
}

impl Store {
    pub(in crate::operations) fn approve_pair(
        self,
        source: &SftpPath,
    ) -> io::Result<ApprovedTrash> {
        self.check_source(source)?;
        let name = crate::ssh::private_sibling_name("tfm-trash-").map_err(|error| {
            io::Error::other(format!("Could not name remote Trash pair: {error:?}"))
        })?;
        let payload = self.files.child(name.as_bytes())?;
        let info = self.info.child(format!("{name}.trashinfo").as_bytes())?;
        Ok(ApprovedTrash {
            source: source.clone(),
            payload,
            info,
            store: self,
        })
    }

    pub(in crate::operations) async fn revalidate(
        &self,
        session: &Session,
        source: &SftpPath,
        cancel: &AtomicBool,
    ) -> io::Result<Vec<SftpPath>> {
        self.check_source(source)?;
        session
            .trash_read(cancel, async |raw| self.observed(raw).await)
            .await
    }

    pub(in crate::operations) async fn verify_raw(&self, raw: &RawSftpSession) -> io::Result<()> {
        if !self.observed(raw).await?.is_empty() {
            return Err(changed("Approved remote Trash directories are missing"));
        }
        Ok(())
    }

    fn check_source(&self, source: &SftpPath) -> io::Result<()> {
        if self.source == *source {
            Ok(())
        } else {
            Err(changed("Remote Trash source differs from approval"))
        }
    }

    async fn observed(&self, raw: &RawSftpSession) -> io::Result<Vec<SftpPath>> {
        let view = sftp_view(raw).await?;
        let mounts = Mounts::parse(&view.mounts)?;
        self.check_view(&view, &mounts)?;
        self.verify_source(raw, &mounts).await?;
        let mut missing = Vec::new();
        for directory in &self.paths {
            if directory
                .recheck(raw, &mounts, self.owner_uid)
                .await?
                .is_none()
            {
                missing.push(directory.path.clone());
            }
        }
        Ok(missing)
    }

    fn check_view(&self, view: &View, mounts: &Mounts) -> io::Result<()> {
        let expected = self.passport.as_ref();
        if view.mount_namespace != expected.mount_namespace
            || view.user_namespace != expected.user_namespace
            || view.uid != self.owner_uid
            || mounts.at(b"/")? != &expected.root
        {
            return Err(changed("Remote Trash namespace or filesystem UID changed"));
        }
        Ok(())
    }

    async fn verify_source(&self, raw: &RawSftpSession, mounts: &Mounts) -> io::Result<()> {
        let attrs = observe_source(raw, &self.source, mounts).await?;
        if !same_named_entry(&self.source_attrs, &attrs)
            || read_target(raw, &self.source, &attrs).await? != self.link_target
            || mounts.at(source_parent(&self.source)?.as_bytes())? != &self.source_mount
        {
            return Err(changed("Remote Trash source or its mount changed"));
        }
        Ok(())
    }
}

impl Namespace {
    async fn discover_store(
        &mut self,
        raw: &RawSftpSession,
        source: &SftpPath,
        exec: &Environment,
    ) -> io::Result<Store> {
        let source_attrs = observe_source(raw, source, &self.mounts).await?;
        let source_parent = source_parent(source)?;
        let source_mount =
            matching_mount(source_parent.as_bytes(), &self.exec_mounts, &self.mounts)?.clone();
        let mut placement = Placement {
            raw,
            mounts: &self.mounts,
            exec_mounts: &self.exec_mounts,
            uid: self.uid,
            directories: &mut self.directories,
            paths: Vec::new(),
        };
        let (root, files, info, original) = placement
            .layout(source, &source_parent, exec, &source_mount)
            .await?;
        let missing = placement
            .paths
            .iter()
            .filter(|directory| directory.observed.is_none())
            .map(|directory| directory.path.clone())
            .collect();
        Ok(Store {
            root,
            files,
            info,
            original,
            missing,
            owner_uid: self.uid,
            offset: exec.offset,
            source: source.clone(),
            link_target: read_target(raw, source, &source_attrs).await?,
            source_attrs,
            passport: self.passport.clone(),
            source_mount,
            paths: placement.paths,
        })
    }
}

fn verify_mapping(exec: &View, wire: &View, left: &Mounts, right: &Mounts) -> io::Result<()> {
    if exec.mount_namespace != wire.mount_namespace
        || exec.user_namespace != wire.user_namespace
        || exec.uid != wire.uid
        || matching_mount(b"/", left, right)?.point != b"/"
    {
        return Err(unavailable(
            "SSH exec and SFTP do not share a verified Linux root and filesystem UID",
        ));
    }
    Ok(())
}

fn matching_mount<'a>(path: &[u8], left: &Mounts, right: &'a Mounts) -> io::Result<&'a Arc<Mount>> {
    let remote = right.at(path)?;
    if left.at(path)? != remote {
        return Err(unavailable(
            "SSH exec and SFTP disagree about a relevant Trash mount",
        ));
    }
    Ok(remote)
}

async fn sftp_view(raw: &RawSftpSession) -> io::Result<View> {
    trash::read_view(raw)
        .await
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::Unsupported => {
                unavailable("SFTP did not expose a verified Linux process mount view")
            }
            _ => error,
        })
}

async fn observe_source(
    raw: &RawSftpSession,
    source: &SftpPath,
    mounts: &Mounts,
) -> io::Result<FileAttributes> {
    let attrs = lstat(raw, source).await?.ok_or(io::ErrorKind::NotFound)?;
    if !matches!(
        attrs.file_type(),
        FileType::File | FileType::Dir | FileType::Symlink
    ) || mounts.contains_mount(source.as_bytes(), attrs.file_type() == FileType::Dir)
    {
        return Err(unavailable(
            "Remote Trash source is a mountpoint, contains a mount, or has an unsupported type",
        ));
    }
    Ok(attrs)
}

async fn read_target(
    raw: &RawSftpSession,
    path: &SftpPath,
    attrs: &FileAttributes,
) -> io::Result<Option<SftpString>> {
    if attrs.file_type() != FileType::Symlink {
        return Ok(None);
    }
    let name = raw
        .readlink(SftpString::from(path.as_bytes()))
        .await
        .map_err(io::Error::other)?;
    let [entry] = name.files.as_slice() else {
        return Err(unavailable("Remote Trash symlink target is unavailable"));
    };
    Ok(Some(entry.filename.clone()))
}

async fn lstat(raw: &RawSftpSession, path: &SftpPath) -> io::Result<Option<FileAttributes>> {
    match raw.lstat(SftpString::from(path.as_bytes())).await {
        Ok(attrs) => Ok(Some(attrs.attrs)),
        Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(Error::Status(status)) if status.status_code == StatusCode::PermissionDenied => {
            Err(unavailable("Remote Trash path metadata is inaccessible"))
        }
        Err(error) => Err(io::Error::other(error)),
    }
}

fn source_parent(source: &SftpPath) -> io::Result<SftpPath> {
    source
        .parent()
        .ok_or_else(|| unavailable("Remote filesystem root cannot be trashed"))
}

fn under(path: &[u8], prefix: &[u8]) -> bool {
    prefix == b"/"
        || path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|tail| tail.starts_with(b"/"))
}

fn unavailable(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}
fn changed(message: &'static str) -> io::Error {
    io::Error::other(message)
}

#[cfg(test)]
pub(in crate::operations) mod tests;
