use super::{Blocker, Coordinator, Held, Plan, destination_claim, invalid};
use crate::operations::{OperationPath, SftpPath};
use std::{
    collections::{HashMap, HashSet},
    io,
};

#[derive(Debug)]
pub(in crate::operations) enum Admission {
    Granted,
    Waiting,
    Inspect(Inspection),
}

#[derive(Debug, Default)]
pub(in crate::operations) struct Inspection {
    pub scopes: Vec<Scope>,
    pub evidence: Evidence,
}

// A plan has at most two authenticated endpoints. Check reads against writers
// and writes against both modes. Only comparable views share a lookup.
#[derive(Debug)]
pub(in crate::operations) struct Scope {
    pub requested: Vec<SftpPath>,
    pub held: Vec<(u64, SftpPath)>,
    #[cfg(test)]
    pub visits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Debug)]
pub(in crate::operations) struct Evidence {
    owners: Vec<(u64, usize, usize)>,
    pub observation: io::Result<Option<(u64, SftpPath)>>,
}

impl Default for Evidence {
    fn default() -> Self {
        Self {
            owners: Vec::new(),
            observation: Ok(None),
        }
    }
}

impl Evidence {
    #[cfg(test)]
    pub(in crate::operations) fn owner_count(&self) -> usize {
        self.owners.len()
    }

    pub(in crate::operations) fn current(&self, coordinator: &Coordinator) -> bool {
        self.owners.iter().all(|&(id, revision, count)| {
            coordinator
                .claims
                .get(&id)
                .is_some_and(|held| held.revision == revision && held.remote.count == count)
        })
    }
}

#[derive(Default)]
pub(super) struct Inventory {
    groups: Vec<Group>,
    // Track exact ownership for recovery without enlarging the exclusion
    // footprint (or restarting inspections) for each child of a write.
    covered: HashSet<SftpPath>,
    count: usize,
}

struct Group {
    endpoint: SftpPath,
    write: bool,
    // True only for approved traversal of a retained directory.
    paths: HashMap<SftpPath, bool>,
}

impl Inventory {
    pub(super) fn insert(&mut self, path: SftpPath, write: bool, retry_directory: bool) {
        let index = self
            .groups
            .iter()
            .position(|group| group.write == write && group.endpoint.same_endpoint(&path))
            .unwrap_or_else(|| {
                self.groups.push(Group {
                    endpoint: path.clone(),
                    write,
                    paths: HashMap::new(),
                });
                self.groups.len() - 1
            });
        self.groups[index]
            .paths
            .entry(path)
            .and_modify(|retry| *retry &= retry_directory)
            .or_insert(retry_directory);
        self.count += 1;
    }

    pub(super) fn retain(&mut self, stages: &HashSet<&SftpPath>) {
        let previous = std::mem::take(self);
        for &stage in stages {
            if previous.covered.contains(stage)
                || previous.groups.iter().any(|g| g.paths.contains_key(stage))
            {
                self.insert(stage.clone(), true, false);
            }
        }
    }

    pub(super) fn len(&self) -> usize {
        self.count
    }

    fn covers(&self, path: &SftpPath) -> bool {
        // A normal write already excludes every competing descendant. A retry
        // traversal does not: it may enclose another job's retained stage.
        let mut parent = path.parent();
        while let Some(directory) = parent {
            if self
                .groups
                .iter()
                .any(|group| group.write && group.paths.get(&directory) == Some(&false))
            {
                return true;
            }
            parent = directory.parent();
        }
        false
    }
}

impl Group {
    fn competes(&self, other: &Self) -> bool {
        (self.write || other.write) && self.endpoint.shares_service(&other.endpoint)
    }
}

// Exact protocol overlaps require no remote evidence. Index component
// boundaries, not string prefixes ("one" must not match "onerous").
struct Exact<'a> {
    targets: HashMap<&'a [u8], bool>,
    parents: HashSet<&'a [u8]>,
}

fn parents(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter()
        .enumerate()
        .filter(|(_, b)| **b == b'/')
        .map(|(i, _)| &path[..i.max(1)])
}

impl<'a> Exact<'a> {
    fn new(requested: &'a Group) -> Self {
        let targets = requested
            .paths
            .iter()
            .map(|(p, retry)| (p.as_bytes(), *retry))
            .collect();
        let parents = requested
            .paths
            .keys()
            .flat_map(|p| parents(p.as_bytes()))
            .collect();
        Self { targets, parents }
    }

    fn blocks(&self, path: &SftpPath, allow_retry: impl Fn() -> bool) -> bool {
        let raw = path.as_bytes();
        self.targets.contains_key(raw)
            || self.parents.contains(raw)
            || parents(raw).any(|parent| {
                self.targets
                    .get(parent)
                    .is_some_and(|retry| !retry || !allow_retry())
            })
    }
}

impl Coordinator {
    pub(in crate::operations) fn reserve(
        &mut self,
        job: u64,
        path: OperationPath,
        siblings: &[SftpPath],
        evidence: &Evidence,
    ) -> io::Result<Admission> {
        match path {
            OperationPath::Local(path) => {
                let claim = destination_claim(&path, true)?;
                Ok(if self.extend(job, [claim])? {
                    Admission::Granted
                } else {
                    Admission::Waiting
                })
            }
            OperationPath::Sftp(path) => self.reserve_remote(job, path, siblings, evidence),
        }
    }

    fn reserve_remote(
        &mut self,
        job: u64,
        path: SftpPath,
        siblings: &[SftpPath],
        evidence: &Evidence,
    ) -> io::Result<Admission> {
        if let Some(held) = self
            .claims
            .get_mut(&job)
            .filter(|held| held.covers(&path, siblings))
        {
            held.remote.covered.insert(path);
            return Ok(Admission::Granted);
        }
        if self.competes(job, &path) {
            let mut additions = Inventory::default();
            additions.insert(path.clone(), true, false);
            for sibling in siblings {
                additions.insert(sibling.clone(), true, false);
            }
            let result = self.check_remote(job, &additions, None, &mut None, evidence)?;
            if !matches!(result, Admission::Granted) {
                return Ok(result);
            }
        }
        let held = self
            .claims
            .get_mut(&job)
            .filter(|held| held.active)
            .ok_or_else(|| invalid("Destination reservation has no active owning job"))?;
        held.remote.insert(path, true, false);
        for sibling in siblings {
            held.remote.insert(sibling.clone(), true, false);
        }
        Ok(Admission::Granted)
    }

    fn competes(&self, job: u64, path: &SftpPath) -> bool {
        self.claims.iter().any(|(&id, held)| {
            id != job
                && held
                    .remote
                    .groups
                    .iter()
                    .any(|g| g.endpoint.shares_service(path))
        })
    }

    pub(super) fn check_remote(
        &self,
        job: u64,
        requested: &Inventory,
        plan: Option<&Plan>,
        blocker: &mut Option<Blocker>,
        evidence: &Evidence,
    ) -> io::Result<Admission> {
        let mut inspection = Inspection::default();
        for (&id, held) in self.claims.iter().filter(|(id, _)| **id != job) {
            if requested
                .groups
                .iter()
                .any(|g| held.remote.groups.iter().any(|h| g.competes(h)))
            {
                inspection
                    .evidence
                    .owners
                    .push((id, held.revision, held.remote.count));
            }
        }
        if inspection.evidence.owners.is_empty() {
            return Ok(Admission::Granted);
        }
        // Additions invalidate a snapshot but need not wake jobs already
        // blocked on this owner. Lifecycle transitions change the revision.
        if inspection.evidence.owners == evidence.owners {
            return match &evidence.observation {
                Ok(Some((id, path))) => self.claims[id].block(*id, plan, path, blocker),
                Ok(None) => Ok(Admission::Granted),
                Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
            };
        }
        for group in &requested.groups {
            match self.scope(job, group, plan) {
                Ok(Some(scope)) => inspection.scopes.push(scope),
                Ok(None) => (),
                Err((id, path)) => return self.claims[&id].block(id, plan, path, blocker),
            }
        }
        Ok(Admission::Inspect(inspection))
    }

    fn scope<'a>(
        &'a self,
        job: u64,
        group: &Group,
        plan: Option<&Plan>,
    ) -> Result<Option<Scope>, (u64, &'a SftpPath)> {
        let exact = Exact::new(group);
        let mut paths = Vec::new();
        for (&id, held) in self.claims.iter().filter(|(id, _)| **id != job) {
            for other in held
                .remote
                .groups
                .iter()
                .filter(|other| group.competes(other))
            {
                // The requester's root may not be the other account's root.
                if !group.endpoint.same_endpoint(&other.endpoint) {
                    return Err((id, &other.endpoint));
                }
                for path in other.paths.keys() {
                    if exact.blocks(path, || held.allows_retry(plan, &group.endpoint, path)) {
                        return Err((id, path));
                    }
                    paths.push((id, path.clone()));
                }
            }
        }
        Ok((!paths.is_empty()).then(|| Scope {
            requested: group.paths.keys().cloned().collect(),
            held: paths,
            #[cfg(test)]
            visits: Default::default(),
        }))
    }
}

impl Held {
    fn covers(&self, path: &SftpPath, siblings: &[SftpPath]) -> bool {
        self.active && siblings.is_empty() && self.remote.covers(path)
    }

    fn allows_retry(&self, plan: Option<&Plan>, endpoint: &SftpPath, stage: &SftpPath) -> bool {
        !self.active
            && endpoint.same_endpoint(stage)
            && plan.is_some_and(|plan| plan.retry_stages.contains(stage))
            && self
                .known_stages
                .as_ref()
                .is_some_and(|stages| stages.contains(stage))
    }

    fn block(
        &self,
        job: u64,
        plan: Option<&Plan>,
        path: &SftpPath,
        blocker: &mut Option<Blocker>,
    ) -> io::Result<Admission> {
        if plan.is_some_and(|plan| plan.retrying) && !self.active {
            let protection = if self.known_stages.is_some() {
                "retained SSH stage"
            } else {
                "quarantined SSH path"
            };
            return Err(io::Error::other(format!(
                "Retry overlaps {protection} {path} from job {job}; inspect the original job before proceeding"
            )));
        }
        *blocker = Some(Blocker {
            job,
            revision: self.revision,
        });
        Ok(Admission::Waiting)
    }
}
