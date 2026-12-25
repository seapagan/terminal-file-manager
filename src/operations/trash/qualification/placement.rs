use super::*;

#[derive(Clone, Debug)]
pub(super) struct Directory {
    pub(super) path: SftpPath,
    mount: Arc<Mount>,
    pub(super) observed: Option<DirectoryAttrs>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DirectoryAttrs {
    mode: u32,
    uid: u32,
    gid: u32,
}

pub(super) struct Placement<'a> {
    pub(super) raw: &'a RawSftpSession,
    pub(super) mounts: &'a Mounts,
    pub(super) exec_mounts: &'a Mounts,
    pub(super) uid: u32,
    pub(super) directories: &'a mut HashMap<Vec<u8>, Option<DirectoryAttrs>>,
    pub(super) paths: Vec<Directory>,
}

#[derive(Clone, Copy)]
enum Policy {
    Existing,
    StoreAncestor,
    Owned { create: bool },
    Private,
    Shared,
}

type StorePaths = (SftpPath, SftpPath, SftpPath);

impl Placement<'_> {
    pub(super) async fn layout(
        &mut self,
        source: &SftpPath,
        source_parent: &SftpPath,
        exec: &Environment,
        source_mount: &Mount,
    ) -> io::Result<(SftpPath, SftpPath, SftpPath, Vec<u8>)> {
        self.chain(source_parent, Policy::Existing, None).await?;
        let ((root, files, info), original) = self.store(source, exec, source_mount).await?;
        Ok((root, files, info, original))
    }

    fn private_paths(
        &self,
        source: &SftpPath,
        root: SftpPath,
        mount: &Mount,
    ) -> io::Result<StorePaths> {
        if source.overlaps(&root) {
            return Err(unavailable("Remote Trash store overlaps the source"));
        }
        let files = root.child(b"files")?;
        let info = root.child(b"info")?;
        for path in [&root, &files, &info] {
            self.same_mount(path, mount)?;
        }
        Ok((root, files, info))
    }

    async fn add_private_paths(&mut self, paths: &StorePaths) -> io::Result<()> {
        for path in [&paths.0, &paths.1, &paths.2] {
            self.add(path, Policy::Private).await?;
        }
        Ok(())
    }

    async fn store(
        &mut self,
        source: &SftpPath,
        exec: &Environment,
        source_mount: &Mount,
    ) -> io::Result<(StorePaths, Vec<u8>)> {
        let home = discovered_directory(source, &exec.home)?;
        let data = if exec.data.starts_with(b"/") {
            discovered_directory(source, &exec.data)?
        } else {
            home.child(b".local")?.child(b"share")?
        };
        let data_mount = matching_mount(data.as_bytes(), self.exec_mounts, self.mounts)?;
        if data_mount.id == source_mount.id {
            self.home_store(&home, &data).await?;
            let paths = self
                .private_store(source, &data, b"Trash", source_mount)
                .await?;
            return Ok((paths, source.as_bytes().to_vec()));
        }
        self.volume_store(source, source_mount).await
    }

    async fn home_store(&mut self, home: &SftpPath, data: &SftpPath) -> io::Result<()> {
        self.chain(home, Policy::StoreAncestor, None).await?;
        self.add(home, Policy::Owned { create: false }).await?;
        if under(data.as_bytes(), home.as_bytes()) {
            self.chain(data, Policy::StoreAncestor, Some(home)).await?;
        } else {
            self.chain(data, Policy::StoreAncestor, None).await?;
            self.add(data, Policy::Owned { create: false }).await?;
        }
        Ok(())
    }

    async fn volume_store(
        &mut self,
        source: &SftpPath,
        mount: &Mount,
    ) -> io::Result<(StorePaths, Vec<u8>)> {
        if mount.root != b"/" {
            return Err(unavailable(
                "Remote Trash volume is mounted from an ambiguous subtree",
            ));
        }
        let top = absolute(source, &mount.point)?;
        self.chain(&top, Policy::StoreAncestor, None).await?;
        let relative = volume_relative(source, &top)?;
        let paths = self.volume_paths(source, &top, mount).await?;
        Ok((paths, relative.to_vec()))
    }

    async fn volume_paths(
        &mut self,
        source: &SftpPath,
        top: &SftpPath,
        mount: &Mount,
    ) -> io::Result<StorePaths> {
        let uid = self.uid.to_string();
        let shared = top.child(b".Trash")?;
        self.same_mount(&shared, mount)?;
        if let Some(paths) = self
            .shared_paths(source, &shared, mount, uid.as_bytes())
            .await?
        {
            return Ok(paths);
        }
        self.private_store(source, top, format!(".Trash-{uid}").as_bytes(), mount)
            .await
    }

    async fn private_store(
        &mut self,
        source: &SftpPath,
        parent: &SftpPath,
        name: &[u8],
        mount: &Mount,
    ) -> io::Result<StorePaths> {
        let paths = self.private_paths(source, parent.child(name)?, mount)?;
        self.add_private_paths(&paths).await?;
        Ok(paths)
    }

    async fn shared_paths(
        &mut self,
        source: &SftpPath,
        shared: &SftpPath,
        mount: &Mount,
        uid: &[u8],
    ) -> io::Result<Option<StorePaths>> {
        if !self.shared_directory(shared).await? {
            return Ok(None);
        }
        let paths = self.private_paths(source, shared.child(uid)?, mount)?;
        let checkpoint = self.paths.len();
        self.add(shared, Policy::Shared).await?;
        match self.add_private_paths(&paths).await {
            Ok(()) => Ok(Some(paths)),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                self.paths.truncate(checkpoint);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn shared_directory(&mut self, path: &SftpPath) -> io::Result<bool> {
        let attrs = match self.directories.get(path.as_bytes()) {
            Some(attrs) => *attrs,
            None => {
                let observed = lstat(self.raw, path).await?;
                let Ok(attrs) = observed.as_ref().map(DirectoryAttrs::read).transpose() else {
                    return Ok(false);
                };
                self.directories.insert(path.as_bytes().to_vec(), attrs);
                attrs
            }
        };
        Ok(attrs.is_some_and(|attrs| attrs.require(Policy::Shared, self.uid).is_ok()))
    }

    fn same_mount(&self, path: &SftpPath, source: &Mount) -> io::Result<()> {
        if matching_mount(path.as_bytes(), self.exec_mounts, self.mounts)?.id != source.id {
            return Err(unavailable(
                "Remote Trash store and source use different mounts",
            ));
        }
        Ok(())
    }

    async fn chain(
        &mut self,
        final_path: &SftpPath,
        ancestor_policy: Policy,
        home: Option<&SftpPath>,
    ) -> io::Result<()> {
        let mut ancestors = vec![final_path.clone()];
        while let Some(parent) = ancestors.last().expect("path chain").parent() {
            ancestors.push(parent);
        }
        for directory in ancestors.iter().rev() {
            let policy = match home {
                Some(home) if directory != home && under(directory.as_bytes(), home.as_bytes()) => {
                    Policy::Owned { create: true }
                }
                _ => ancestor_policy,
            };
            self.add(directory, policy).await?;
        }
        Ok(())
    }

    async fn add(&mut self, path: &SftpPath, policy: Policy) -> io::Result<()> {
        if let Some(prior) = self.paths.iter().find(|entry| entry.path == *path) {
            return self.check_directory(prior, policy);
        }
        let mount = matching_mount(path.as_bytes(), self.exec_mounts, self.mounts)?.clone();
        let directory = Directory {
            path: path.clone(),
            mount,
            observed: self.observe(path).await?,
        };
        self.check_directory(&directory, policy)?;
        self.paths.push(directory);
        Ok(())
    }

    async fn observe(&mut self, path: &SftpPath) -> io::Result<Option<DirectoryAttrs>> {
        if let Some(attrs) = self.directories.get(path.as_bytes()) {
            return Ok(*attrs);
        }
        let attrs = DirectoryAttrs::observe(self.raw, path).await?;
        self.directories.insert(path.as_bytes().to_vec(), attrs);
        Ok(attrs)
    }

    fn check_directory(&self, directory: &Directory, policy: Policy) -> io::Result<()> {
        match directory.observed {
            Some(attrs) => attrs.require(policy, self.uid),
            None if matches!(policy, Policy::Private | Policy::Owned { create: true }) => {
                self.can_create(&directory.path, &directory.mount)
            }
            None => Err(unavailable("Required remote Trash directory is missing")),
        }
    }

    fn can_create(&self, path: &SftpPath, mount: &Mount) -> io::Result<()> {
        let parent = source_parent(path)?;
        let parent = self
            .paths
            .iter()
            .find(|entry| entry.path == parent)
            .ok_or_else(|| unavailable("Remote Trash creation parent was not checked"))?;
        if parent.mount.id != mount.id
            || parent
                .observed
                .is_some_and(|attrs| !attrs.allows_setup(self.uid))
        {
            return Err(unavailable(
                "Remote Trash cannot create a private directory in its parent",
            ));
        }
        Ok(())
    }
}

impl Directory {
    pub(super) async fn recheck(
        &self,
        raw: &RawSftpSession,
        mounts: &Mounts,
        uid: u32,
    ) -> io::Result<Option<DirectoryAttrs>> {
        if mounts.at(self.path.as_bytes())? != &self.mount {
            return Err(changed("Remote Trash path mount changed"));
        }
        let actual = DirectoryAttrs::observe(raw, &self.path).await?;
        match (self.observed, actual) {
            (None, Some(attrs)) => attrs.require(Policy::Private, uid)?,
            (before, after) if before == after => {}
            _ => return Err(changed("Remote Trash directory evidence changed")),
        }
        Ok(actual)
    }
}

impl DirectoryAttrs {
    async fn observe(raw: &RawSftpSession, path: &SftpPath) -> io::Result<Option<Self>> {
        lstat(raw, path).await?.as_ref().map(Self::read).transpose()
    }

    fn read(attrs: &FileAttributes) -> io::Result<Self> {
        if attrs.file_type() != FileType::Dir {
            return Err(unavailable(
                "Remote Trash requires no-follow directory paths",
            ));
        }
        let (Some(mode), Some(uid), Some(gid)) = (attrs.permissions, attrs.uid, attrs.gid) else {
            return Err(unavailable(
                "Remote Trash directory ownership or mode is unavailable",
            ));
        };
        Ok(Self { mode, uid, gid })
    }

    fn require(self, policy: Policy, uid: u32) -> io::Result<()> {
        let owner = self.uid == uid;
        let restricted = self.mode & 0o022 == 0;
        let sticky = self.mode & 0o1000 != 0;
        let allowed = match policy {
            Policy::Existing => true,
            Policy::StoreAncestor => self.trusted(uid, restricted || sticky),
            Policy::Owned { .. } => owner && restricted,
            Policy::Private => owner && self.mode & 0o7777 == 0o700,
            Policy::Shared => self.trusted(uid, sticky),
        };
        if allowed {
            Ok(())
        } else {
            Err(unavailable(
                "Remote Trash directory ownership or permissions are unsafe",
            ))
        }
    }

    fn trusted(self, uid: u32, permissions_ok: bool) -> bool {
        permissions_ok && [0, uid].contains(&self.uid)
    }

    fn allows_setup(self, uid: u32) -> bool {
        uid == 0
            || self.uid == uid && self.mode & 0o300 == 0o300
            || self.uid == 0 && self.mode & 0o1003 == 0o1003
    }
}

fn volume_relative<'a>(source: &'a SftpPath, top: &SftpPath) -> io::Result<&'a [u8]> {
    source
        .as_bytes()
        .strip_prefix(top.as_bytes())
        .map(|path| path.strip_prefix(b"/").unwrap_or(path))
        .filter(|path| !path.is_empty())
        .ok_or_else(|| unavailable("Remote Trash source is outside its volume"))
}

fn discovered_directory(anchor: &SftpPath, bytes: &[u8]) -> io::Result<SftpPath> {
    if !bytes.starts_with(b"/") {
        return Err(unavailable(
            "Remote Trash requires an absolute home and data directory",
        ));
    }
    let mut normalized = Vec::with_capacity(bytes.len());
    for component in bytes.split(|&byte| byte == b'/') {
        match component {
            b"" | b"." => {}
            b".." => {
                return Err(unavailable(
                    "Remote Trash home and data paths cannot contain '..'",
                ));
            }
            _ => {
                normalized.push(b'/');
                normalized.extend_from_slice(component);
            }
        }
    }
    if normalized.is_empty() {
        normalized.push(b'/');
    }
    absolute(anchor, &normalized)
}

fn absolute(anchor: &SftpPath, bytes: &[u8]) -> io::Result<SftpPath> {
    // Linux PATH_MAX includes the terminating NUL.
    if bytes.len() >= 4096 {
        return Err(unavailable(
            "Remote Trash directory exceeds the Linux path limit",
        ));
    }
    let path = bytes
        .strip_prefix(b"/")
        .ok_or_else(|| unavailable("Remote Trash requires an absolute home and data directory"))?;
    let mut root = anchor.clone();
    while let Some(parent) = root.parent() {
        root = parent;
    }
    if path.is_empty() {
        return Ok(root);
    }
    for component in path.split(|&byte| byte == b'/') {
        root = root.child(component)?;
    }
    Ok(root)
}
