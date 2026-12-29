use super::*;
use std::collections::HashMap;

mod attributes;
mod retained_stages;

#[derive(Default)]
pub(super) struct Evidence {
    pub(super) source_distinct: bool,
    unresolved: Option<Vec<SftpPath>>,
}

#[derive(Default)]
pub(super) struct Publications {
    exact: HashSet<OperationPath>,
    children: HashMap<OperationPath, HashSet<OperationPath>>,
    remote_depths: HashMap<usize, Vec<SftpPath>>,
}

impl Publications {
    pub(super) fn insert(&mut self, path: OperationPath) {
        if !self.exact.insert(path.clone()) {
            return;
        }
        if let OperationPath::Sftp(remote) = &path {
            self.remote_depths
                .entry(remote.depth())
                .or_default()
                .push(remote.clone());
        }
        let mut child = path;
        while let Some(directory) = parent(&child) {
            if !self
                .children
                .entry(directory.clone())
                .or_default()
                .insert(child)
            {
                break;
            }
            child = directory;
        }
    }

    pub(super) fn contains(&self, path: &OperationPath) -> bool {
        self.exact.contains(path)
    }

    fn branches<'a>(
        &'a self,
        parents: &'a [OperationPath],
    ) -> impl Iterator<Item = &'a OperationPath> {
        parents
            .iter()
            .filter_map(|path| self.children.get(path))
            .flatten()
    }
}

impl FromIterator<OperationPath> for Publications {
    fn from_iter<T: IntoIterator<Item = OperationPath>>(paths: T) -> Self {
        let mut publications = Self::default();
        for path in paths {
            publications.insert(path);
        }
        publications
    }
}

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn check_selected_directory_overlap(&mut self) -> Result<()> {
        let Some(destination) = shared_selection_destination(self.plan) else {
            return Ok(());
        };
        let target = ancestry(&OperationPath::Sftp(destination.clone()));
        let mut observed = HashMap::new();
        for entry in self
            .plan
            .operands
            .iter()
            .filter(|entry| entry.may_recurse())
        {
            self.check_cancel()?;
            let source = self.plan.operation_source(entry)?;
            let source = ancestry(&source);
            if source.len() <= target.len()
                && self
                    .remote_ancestries_overlap(&source, &target, &mut observed)
                    .await?
            {
                return Err(safety::changed(
                    "SSH destination may overlap a selected source directory",
                ));
            }
        }
        Ok(())
    }

    pub(super) async fn require_unaliased(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Option<&Item>,
        evidence: &Evidence,
    ) -> Result<()> {
        same_endpoint::require_distinct(&source.path, target)?;
        if !evidence.source_distinct && self.remote_alias_overlap(source, target, previous).await? {
            return Err(safety::changed(
                "SFTP source and destination may resolve to the same entry or directory",
            ));
        }
        Ok(())
    }

    pub(super) async fn remote_alias_overlap(
        &mut self,
        source: &Item,
        target: &OperationPath,
        previous: Option<&Item>,
    ) -> Result<bool> {
        let (OperationPath::Sftp(from), OperationPath::Sftp(to)) = (&source.path, target) else {
            return Ok(false);
        };
        if !from.shares_service(to) {
            return Ok(false);
        }
        let from = ancestry(&source.path);
        let to = ancestry(target);
        // The resolved transfer has already checked that each strict ancestor
        // is a directory. A leaf cannot alias that ancestor.
        let could_overlap = match from.len().cmp(&to.len()) {
            std::cmp::Ordering::Less => source.entry.may_recurse(),
            std::cmp::Ordering::Equal => previous.is_some(),
            std::cmp::Ordering::Greater => previous.is_some_and(|item| item.entry.may_recurse()),
        };
        if !could_overlap {
            return Ok(false);
        }
        self.remote_ancestries_overlap(&from, &to, &mut HashMap::new())
            .await
    }

    async fn remote_ancestries_overlap(
        &mut self,
        source: &[OperationPath],
        target: &[OperationPath],
        observed: &mut HashMap<OperationPath, Option<HashSet<Vec<u8>>>>,
    ) -> Result<bool> {
        for (from, to) in source.iter().skip(1).zip(target.windows(2)) {
            if name(from) == name(&to[1]) {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = observed.entry(to[0].clone())
            {
                entry.insert(self.directory_names(&to[0]).await?);
            }
            if observed[&to[0]]
                .as_ref()
                .is_some_and(|names| names.contains(name(from)) && names.contains(name(&to[1])))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) async fn published_destination(
        &mut self,
        previous: &Item,
        evidence: &Evidence,
    ) -> Result<bool> {
        if self.committed_destinations.contains(&previous.path) {
            return Ok(true);
        }
        if self.committed_destinations.exact.is_empty()
            || evidence.unresolved.as_ref().is_some_and(Vec::is_empty)
        {
            return Ok(false);
        }
        for path in self
            .publication_candidates(&previous.path, evidence)
            .await?
        {
            if self.committed_destinations.contains(&path)
                && (evidence.unresolved.is_some()
                    || self.possibly_same_entry(&path, previous).await?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn publication_candidates(
        &mut self,
        path: &OperationPath,
        evidence: &Evidence,
    ) -> Result<Vec<OperationPath>> {
        let chain = ancestry(path);
        let mut possible = vec![chain[0].clone()];
        for pair in chain.windows(2) {
            possible = self
                .publication_children(&possible, &pair[0], &pair[1], evidence)
                .await?;
            if possible.is_empty() {
                break;
            }
        }
        Ok(possible)
    }

    async fn publication_children(
        &mut self,
        parents: &[OperationPath],
        directory: &OperationPath,
        child: &OperationPath,
        evidence: &Evidence,
    ) -> Result<Vec<OperationPath>> {
        // Follow only branches that still plausibly share the destination's directory.
        let names = if self
            .committed_destinations
            .branches(parents)
            .any(|path| evidence.includes(path) && name(path) != name(child))
        {
            self.directory_names(directory).await?
        } else {
            None
        };
        let listed = names.as_ref().filter(|names| names.contains(name(child)));
        // Two raw names in one directory are separate entries, including hardlinks.
        Ok(self
            .committed_destinations
            .branches(parents)
            .filter(|path| evidence.includes(path))
            .filter(|path| {
                name(path) == name(child) || listed.is_none_or(|names| !names.contains(name(path)))
            })
            .cloned()
            .collect())
    }

    async fn possibly_same_entry(&mut self, path: &OperationPath, previous: &Item) -> Result<bool> {
        let path = match path {
            OperationPath::Sftp(path) => return self.remote_publication_exists(path).await,
            OperationPath::Local(path) => path,
        };
        let Some(current) = safety::existing(path)? else {
            return Ok(false);
        };
        let object = |entry: &Entry| entry.identity.as_ref().and_then(|id| id.object);
        Ok(match (object(&current), object(&previous.entry)) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        })
    }

    async fn remote_publication_exists(&mut self, path: &SftpPath) -> Result<bool> {
        match self.remote_attributes(path).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) if attributes::unavailable(&error) => Ok(true),
            Err(error) => Err(self.remote_error(error)),
        }
    }

    pub(super) async fn listed_as(
        &mut self,
        directory: &OperationPath,
        first: &[u8],
        second: &[u8],
    ) -> Result<(bool, bool)> {
        let names = self
            .directory_names(directory)
            .await?
            .ok_or_else(|| safety::changed("SFTP directory names could not be verified"))?;
        Ok((names.contains(first), names.contains(second)))
    }

    async fn directory_names(
        &mut self,
        directory: &OperationPath,
    ) -> Result<Option<HashSet<Vec<u8>>>> {
        match directory {
            OperationPath::Local(path) => fs::read_dir(path)?
                .map(|entry| Ok(entry?.file_name().as_encoded_bytes().to_vec()))
                .collect::<Result<_>>()
                .map(Some),
            OperationPath::Sftp(path) => {
                let result = cancellable(self.cancel, |cancelled| {
                    self.endpoints
                        .for_path(path)
                        .list(path.as_bytes(), cancelled)
                })
                .await;
                let entries = match result {
                    Ok(entries) => entries,
                    Err(error) if attributes::unavailable(&error) => return Ok(None),
                    Err(error) => return Err(self.remote_error(error)),
                };
                listed_sftp_names(path, entries.map(|(entry, _)| entry)).map(Some)
            }
        }
    }
}

fn shared_selection_destination(plan: &Plan) -> Option<&SftpPath> {
    let approved = plan.sftp.as_ref()?;
    let source = approved.source.as_ref()?;
    let destination = approved.destination.as_ref()?;
    (approved.route != SftpRoute::Standalone
        && plan.operands.len() >= 2
        && source.shares_service(destination))
    .then_some(destination)
}

fn listed_name(parent: &SftpPath, entry: Entry) -> Result<Vec<u8>> {
    let entry = entry
        .remote
        .ok_or_else(|| invalid("Missing SFTP listing path"))?;
    if !matches!(entry.name.as_bytes(), b"." | b"..") {
        parent.listed_child(&entry)?;
    }
    Ok(entry.name.as_bytes().to_vec())
}

pub(in crate::operations) fn listed_sftp_names(
    parent: &SftpPath,
    entries: impl Iterator<Item = Entry>,
) -> Result<HashSet<Vec<u8>>> {
    entries.map(|entry| listed_name(parent, entry)).collect()
}

impl Evidence {
    fn includes(&self, path: &OperationPath) -> bool {
        self.unresolved.as_ref().is_none_or(|paths| match path {
            OperationPath::Sftp(branch) => paths
                .iter()
                .any(|path| path.same_endpoint(branch) && path.overlaps(branch)),
            OperationPath::Local(_) => true,
        })
    }
}

pub(super) fn case_rename_candidate(source: &OperationPath, target: &OperationPath) -> bool {
    let (OperationPath::Sftp(source), OperationPath::Sftp(target)) = (source, target) else {
        return false;
    };
    let (from, to) = (source.filename(), target.filename());
    source.parent() == target.parent()
        && from != to
        && (from.eq_ignore_ascii_case(to)
            || matches!((std::str::from_utf8(from), std::str::from_utf8(to)),
                (Ok(from), Ok(to))
                    if from.chars().flat_map(char::to_lowercase).eq(to.chars().flat_map(char::to_lowercase))))
}

fn ancestry(path: &OperationPath) -> Vec<OperationPath> {
    let mut chain = vec![path.clone()];
    while let Some(directory) = parent(chain.last().expect("path ancestry")) {
        chain.push(directory);
    }
    chain.reverse();
    chain
}

fn name(path: &OperationPath) -> &[u8] {
    match path {
        OperationPath::Local(path) => path
            .file_name()
            .map_or(b"", std::ffi::OsStr::as_encoded_bytes),
        OperationPath::Sftp(path) => path.filename(),
    }
}

fn parent(path: &OperationPath) -> Option<OperationPath> {
    match path {
        OperationPath::Local(path) => path
            .parent()
            .map(|parent| OperationPath::Local(parent.into())),
        OperationPath::Sftp(path) => path.parent().map(OperationPath::Sftp),
    }
}
