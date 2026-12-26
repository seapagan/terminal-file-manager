use super::{Operation, Plan, plan::invalid};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Debug)]
struct NativeClaim {
    path: PathBuf,
    object: Option<(u64, u64)>,
    write: bool,
    unknown_aliases: bool,
    objects: HashSet<(u64, u64)>,
}

#[derive(Debug)]
enum Claim {
    Native(NativeClaim),
    Sftp {
        path: super::SftpPath,
        write: bool,
        retry_directory: bool,
    },
}

mod aliases;
#[cfg(test)]
pub(super) use aliases::DIRECTORY_SCANS;
mod trash;

struct Held {
    claims: Vec<Claim>,
    active: bool,
    revision: usize,
    known_stages: Option<HashSet<super::SftpPath>>,
}

pub(super) struct Blocker {
    job: u64,
    revision: usize,
}

/// One process-wide coordinator for operation claims and active worker slots.
pub struct Coordinator {
    limit: std::num::NonZeroUsize,
    claims: BTreeMap<u64, Held>,
}

impl Default for Coordinator {
    fn default() -> Self {
        Self::with_concurrency(super::DEFAULT_CONCURRENCY)
    }
}

impl Coordinator {
    pub(super) fn with_concurrency(limit: std::num::NonZeroUsize) -> Self {
        Self {
            limit,
            claims: BTreeMap::new(),
        }
    }

    /// Acquire every claim together, or acquire none. Run on a worker.
    ///
    /// # Errors
    /// Reports ambiguous/unavailable namespace or identity; never grants a weak lock.
    pub fn acquire(&mut self, job: u64, plan: &Plan) -> io::Result<bool> {
        self.acquire_pending(job, plan, &mut None)
    }

    pub(super) fn acquire_pending(
        &mut self,
        job: u64,
        plan: &Plan,
        blocker: &mut Option<Blocker>,
    ) -> io::Result<bool> {
        if self.claims.contains_key(&job) {
            return Err(invalid("Job already holds claims"));
        }
        if self.active() >= self.limit.get()
            || blocker.as_ref().is_some_and(|blocker| {
                self.claims
                    .get(&blocker.job)
                    .is_some_and(|held| held.revision == blocker.revision)
            })
            || aliases::blocked_native_tree(self, plan)
        {
            return Ok(false);
        }
        // A blocker keeps only the conflicting claim's owner, never a candidate inventory.
        let claims = footprint(plan)?;
        if let Some(waiting) = self.blocked_claim(plan, &claims)? {
            *blocker = Some(waiting);
            return Ok(false);
        }
        self.claims.insert(
            job,
            Held {
                claims,
                active: true,
                revision: 0,
                known_stages: None,
            },
        );
        Ok(true)
    }

    fn blocked_claim(&self, plan: &Plan, claims: &[Claim]) -> io::Result<Option<Blocker>> {
        for (&job, held) in &self.claims {
            for current in &held.claims {
                if !claims.iter().any(|next| held.blocks(plan, current, next)) {
                    continue;
                }
                if plan.retrying
                    && !held.active
                    && let Claim::Sftp { path, .. } = current
                {
                    let protection = if held.known_stages.is_some() {
                        "retained SSH stage"
                    } else {
                        "quarantined SSH path"
                    };
                    return Err(io::Error::other(format!(
                        "Retry overlaps {protection} {path} from job {job}; inspect the original job before proceeding"
                    )));
                }
                return Ok(Some(Blocker {
                    job,
                    revision: held.revision,
                }));
            }
        }
        Ok(None)
    }

    /// Release only after acknowledged completion/cancellation or reconciliation.
    pub fn release(&mut self, job: u64) {
        self.claims.remove(&job);
    }

    /// Active workers; quarantined claims retain conflicts without consuming a slot.
    pub fn active(&self) -> usize {
        self.claims.values().filter(|held| held.active).count()
    }

    /// An acknowledged stopped worker releases its slot while unresolved claims remain held.
    pub fn quarantine(&mut self, job: u64) {
        if let Some(held) = self.claims.get_mut(&job) {
            held.active = false;
            held.known_stages = None;
            held.revision += 1;
        }
    }

    pub(super) fn retain_sftp_stages(&mut self, job: u64, record: &super::Record) {
        let stages: HashSet<_> = record.retained_sftp_stages().collect();
        if let Some(held) = self.claims.get_mut(&job) {
            held.claims
                .retain(|claim| matches!(claim, Claim::Sftp { path, .. } if stages.contains(path)));
            held.active = false;
            held.known_stages = Some(record.retryable_sftp_stages().cloned().collect());
            held.revision += 1;
            if held.claims.is_empty() {
                self.release(job);
            }
        }
    }

    pub(super) fn resume(&mut self, job: u64) -> io::Result<bool> {
        if self.active() >= self.limit.get() {
            return Ok(false);
        }
        let held = self
            .claims
            .get_mut(&job)
            .ok_or_else(|| invalid("Reconciliation has no retained claims"))?;
        if held.active {
            return Err(invalid("Job is still active"));
        }
        held.active = true;
        Ok(true)
    }

    pub(super) fn reserve_destination(
        &mut self,
        job: u64,
        path: super::OperationPath,
    ) -> io::Result<bool> {
        self.extend(job, [transfer_destination_claim(path)?])
    }

    /// Claim newly allocated private objects before payload writes, including native aliases.
    ///
    /// # Errors
    /// Refuses changed ownership evidence or a job without its original claims.
    pub fn own_stage(
        &mut self,
        job: u64,
        root: &crate::fs::Entry,
        payload: &crate::fs::Entry,
    ) -> io::Result<bool> {
        super::safety::revalidate(root, false).map_err(|error| io::Error::other(error.detail))?;
        super::safety::revalidate(payload, true).map_err(|error| io::Error::other(error.detail))?;
        let additions = [
            Claim::Native(stage_claim(root)?),
            Claim::Native(stage_claim(payload)?),
        ];
        self.extend(job, additions)
    }

    fn extend<const N: usize>(&mut self, job: u64, additions: [Claim; N]) -> io::Result<bool> {
        if self
            .claims
            .iter()
            .filter(|(id, _)| **id != job)
            .flat_map(|(_, held)| &held.claims)
            .any(|held| additions.iter().any(|next| conflicts(held, next)))
        {
            return Ok(false);
        }
        let held = self
            .claims
            .get_mut(&job)
            .ok_or_else(|| invalid("Stage has no owning job"))?;
        held.claims.extend(additions);
        Ok(true)
    }
}

impl Held {
    fn blocks(&self, plan: &Plan, current: &Claim, next: &Claim) -> bool {
        if !conflicts(current, next) {
            return false;
        }
        let (
            Claim::Sftp { path: stage, .. },
            Claim::Sftp {
                path,
                retry_directory: true,
                ..
            },
        ) = (current, next)
        else {
            return true;
        };
        // The stopped job keeps its exact stage claim. Only retry traversal of
        // its recorded directory can overlap it, never a new reservation.
        self.active
            || !path.strict_ancestor_of(stage)
            || !plan.retry_stages.contains(stage)
            || !self
                .known_stages
                .as_ref()
                .is_some_and(|stages| stages.contains(stage))
    }
}

fn stage_claim(entry: &crate::fs::Entry) -> io::Result<NativeClaim> {
    let mut claim = source_claim(entry, Operation::Delete, None)?;
    claim
        .object
        .ok_or_else(|| invalid("Private stage native identity unavailable"))?;
    claim.unknown_aliases = false;
    Ok(claim)
}

fn footprint(plan: &Plan) -> io::Result<Vec<Claim>> {
    if plan.sftp.is_some() {
        return sftp_footprint(plan);
    }
    let mut claims = Vec::new();
    #[cfg(target_os = "linux")]
    if plan.operation == Operation::Trash {
        for entry in &plan.operands {
            for root in super::trash::claim_roots(entry)? {
                claims.push(trash_claim(&root)?);
            }
        }
    }
    if let Some(staging_namespace) = staging_claim(plan)? {
        claims.push(staging_namespace);
    }
    operand_claims(plan, &mut claims)?;
    claims.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(claims.into_iter().map(Claim::Native).collect())
}

fn sftp_footprint(plan: &Plan) -> io::Result<Vec<Claim>> {
    if plan
        .approved_sftp_route()
        .is_some_and(|(route, _)| route == super::SftpRoute::Standalone)
    {
        return sftp_mutation_footprint(plan);
    }

    let mut claims = Vec::new();
    if let Some(staging) = staging_claim(plan)? {
        claims.push(Claim::Native(staging));
    }
    for entry in &plan.operands {
        let source = plan.operation_source(entry)?;
        // The worker can ask for a new destination while using this source.
        let target = plan.operation_target(entry);
        let retry_directory = target
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .and_then(|target| plan.retained_directory(&source, target))
            .is_some_and(|directory| directory.observed.is_some());
        claims.push(sftp_source_claim(plan, entry, source)?);
        if let Ok(Some(target)) = target {
            claims.push(destination_footprint(target, retry_directory)?);
        }
    }
    Ok(claims)
}

fn sftp_mutation_footprint(plan: &Plan) -> io::Result<Vec<Claim>> {
    plan.validate_sftp_mutation()?;
    let mut claims = Vec::new();
    let trash_preview = plan
        .preview
        .as_ref()
        .filter(|_| plan.operation == Operation::Trash);
    for entry in &plan.operands {
        let source = plan.operation_source(entry)?;
        if let Some(preview) = trash_preview {
            trash::add_trash_claims(preview, &source, &mut claims)?;
        }
        claims.push(sftp_source_claim(plan, entry, source)?);
    }
    if let Some(target) = plan.sftp_mutation_target()? {
        claims.push(transfer_destination_claim(super::OperationPath::Sftp(
            target,
        ))?);
    }
    Ok(claims)
}

fn sftp_source_claim(
    plan: &Plan,
    entry: &crate::fs::Entry,
    path: super::OperationPath,
) -> io::Result<Claim> {
    match path {
        super::OperationPath::Local(_) => {
            source_claim(entry, plan.operation, None).map(Claim::Native)
        }
        super::OperationPath::Sftp(path) => Ok(Claim::Sftp {
            path,
            write: plan.operation != Operation::Copy,
            retry_directory: false,
        }),
    }
}

fn transfer_destination_claim(path: super::OperationPath) -> io::Result<Claim> {
    destination_footprint(path, false)
}

fn destination_footprint(path: super::OperationPath, retry_directory: bool) -> io::Result<Claim> {
    match path {
        super::OperationPath::Local(path) => destination_claim(&path, true).map(Claim::Native),
        super::OperationPath::Sftp(path) => Ok(Claim::Sftp {
            path,
            write: true,
            retry_directory,
        }),
    }
}

fn operand_claims(plan: &Plan, claims: &mut Vec<NativeClaim>) -> io::Result<()> {
    for entry in &plan.operands {
        claims.push(source_claim(entry, plan.operation, plan.preview.as_ref())?);
        if let Some(destination) = plan.target(entry) {
            claims.push(destination_claim(&destination, true)?);
        }
    }
    if plan.operands.is_empty()
        && let Some(destination) = &plan.destination
    {
        claims.push(destination_claim(destination, true)?);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn trash_claim(root: &Path) -> io::Result<NativeClaim> {
    Ok(NativeClaim {
        path: future_namespace(root)?,
        object: crate::fs::inspect(root)
            .identity
            .and_then(|identity| identity.object),
        write: true,
        unknown_aliases: false,
        objects: HashSet::new(),
    })
}

#[cfg(target_os = "linux")]
fn future_namespace(path: &Path) -> io::Result<PathBuf> {
    let mut ancestor = std::path::absolute(path)?;
    let mut missing = Vec::new();
    loop {
        match std::fs::canonicalize(&ancestor) {
            Ok(mut resolved) => {
                for name in missing.into_iter().rev() {
                    resolved.push(name);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| invalid("Trash namespace unavailable"))?
                        .to_owned(),
                );
                ancestor.pop();
            }
            Err(error) => return Err(error),
        }
    }
}

fn source_claim(
    entry: &crate::fs::Entry,
    operation: Operation,
    preview: Option<&super::Preview>,
) -> io::Result<NativeClaim> {
    let identity = entry
        .identity
        .as_ref()
        .ok_or_else(|| invalid("Missing source identity"))?;
    // Destructive workers refuse descendants outside this immutable approval before mutation.
    let objects = match preview.filter(|_| {
        entry.may_recurse() && matches!(operation, Operation::Delete | Operation::Trash)
    }) {
        Some(preview) => preview.claim_objects(entry),
        None => aliases::capture(entry),
    };
    Ok(NativeClaim {
        path: namespace(entry.local_path())?,
        object: identity.object,
        write: operation != Operation::Copy,
        unknown_aliases: objects.is_err(),
        objects: objects.unwrap_or_default(),
    })
}

fn staging_claim(plan: &Plan) -> io::Result<Option<NativeClaim>> {
    if !matches!(plan.operation, Operation::Copy | Operation::Move) {
        return Ok(None);
    }
    let Some(directory) = &plan.destination else {
        return Ok(None);
    };
    // Only private staging names are mutated here, not arbitrary existing descendants.
    destination_claim(directory, false).map(Some)
}

fn destination_claim(path: &Path, recursive: bool) -> io::Result<NativeClaim> {
    let entry = match std::fs::symlink_metadata(path) {
        Ok(_) => Some(crate::fs::inspect(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let objects = entry
        .as_ref()
        .filter(|_| recursive)
        .map(aliases::capture)
        .transpose();
    let path = namespace(path)?;
    // An absent target belongs to its native parent, including through bind/junction aliases.
    let owner = entry.unwrap_or_else(|| crate::fs::inspect(path.parent().unwrap_or(&path)));
    let object = owner.identity.and_then(|id| id.object);
    Ok(NativeClaim {
        path,
        object,
        write: true,
        unknown_aliases: objects.is_err() || object.is_none(),
        objects: objects.unwrap_or_default().unwrap_or_default(),
    })
}

pub(super) fn namespace(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let parent = absolute
        .parent()
        .ok_or_else(|| invalid("Filesystem root cannot be mutated"))?;
    let name = absolute
        .file_name()
        .ok_or_else(|| invalid("Missing entry name"))?;
    Ok(std::fs::canonicalize(parent)?.join(name))
}

fn conflicts(a: &Claim, b: &Claim) -> bool {
    match (a, b) {
        (Claim::Native(a), Claim::Native(b)) => native_conflicts(a, b),
        (
            Claim::Sftp {
                path: a,
                write: a_write,
                ..
            },
            Claim::Sftp {
                path: b,
                write: b_write,
                ..
            },
        ) => (*a_write || *b_write) && a.overlaps(b),
        _ => false,
    }
}

fn native_conflicts(a: &NativeClaim, b: &NativeClaim) -> bool {
    if !a.write && !b.write {
        return false;
    }
    // Incomplete, changed or mounted inventories cannot establish independent ownership.
    if a.unknown_aliases || b.unknown_aliases {
        return true;
    }
    if object_conflicts(a, b) {
        return true;
    }
    #[cfg(windows)]
    {
        windows_overlap(&a.path, &b.path)
    }
    #[cfg(not(windows))]
    {
        a.path.starts_with(&b.path) || b.path.starts_with(&a.path)
    }
}

fn object_conflicts(a: &NativeClaim, b: &NativeClaim) -> bool {
    a.object
        .into_iter()
        .chain(a.objects.iter().copied())
        .any(|object| b.object == Some(object) || b.objects.contains(&object))
}

#[cfg(windows)]
fn windows_overlap(a: &Path, b: &Path) -> bool {
    let normalized = |path: &Path| {
        path.to_str()
            .filter(|text| text.is_ascii())
            .map(|text| PathBuf::from(text.to_ascii_lowercase()))
    };
    match (normalized(a), normalized(b)) {
        (Some(a), Some(b)) => a.starts_with(&b) || b.starts_with(&a),
        // Unknown native case equivalence conservatively serializes the namespace.
        _ => true,
    }
}

#[cfg(test)]
mod tests;
