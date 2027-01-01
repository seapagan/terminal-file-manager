use super::*;
use crate::{
    fs::{Entry, remote::same_named_entry},
    operations::{SftpPath, execute::sftp::aliases::listed_sftp_names, locks::remote::Scope},
    ssh::Session,
};
use russh_sftp::protocol::FileAttributes;
use std::collections::HashSet;

type Owner = (u64, SftpPath);

#[derive(Default)]
struct Branch<'a> {
    held: Option<&'a Owner>,
    requested: bool,
    descendants: Vec<(&'a [u8], Option<&'a Owner>)>,
}

type Children<'a> = HashMap<&'a [u8], Branch<'a>>;

impl<'a> Branch<'a> {
    fn shared_subtree(&self) -> bool {
        self.held.is_some()
            && self.descendants.iter().any(|(_, owner)| owner.is_none())
            && self.descendants.iter().any(|(_, owner)| owner.is_some())
    }

    async fn split(self, cancel: &AtomicBool) -> io::Result<Children<'a>> {
        let mut children = Children::new();
        for (index, (raw, held)) in self.descendants.into_iter().enumerate() {
            if index % 256 == 0 {
                tokio::task::yield_now().await;
                crate::fs::check_cancelled(cancel)?;
            }
            let mut parts = raw.splitn(2, |&byte| byte == b'/');
            let name = parts.next().expect("component");
            let child = children.entry(name).or_default();
            if held.is_some() {
                child.held = held;
            } else {
                child.requested = true;
            }
            if let Some(rest) = parts.next() {
                child.descendants.push((rest, held));
            }
        }
        Ok(children)
    }
}

pub(super) async fn conflict(
    session: &Session,
    scope: &Scope,
    cancel: &AtomicBool,
) -> io::Result<Option<Owner>> {
    let mut root = scope.requested[0].clone();
    while let Some(parent) = root.parent() {
        root = parent;
    }
    let mut initial = Branch::default();
    initial.descendants.extend(
        scope
            .held
            .iter()
            .map(|owner| (&owner.1.as_bytes()[1..], Some(owner))),
    );
    initial.descendants.extend(
        scope
            .requested
            .iter()
            .map(|path| (&path.as_bytes()[1..], None)),
    );
    let mut pending = vec![(root, initial)];
    while let Some((parent, branch)) = pending.pop() {
        #[cfg(test)]
        scope
            .visits
            .fetch_add(branch.descendants.len(), Ordering::Relaxed);
        let children = branch.split(cancel).await?;
        if children.len() > 1
            && let Some(owner) = divergent(session, &parent, &children, cancel).await?
        {
            return Ok(Some(owner.clone()));
        }
        // Exact terminal overlaps were handled at admission, including the
        // retained-directory exception. Descend only through shared prefixes.
        for (name, child) in children {
            if child.shared_subtree() {
                pending.push((parent.child(name)?, child));
            }
        }
    }
    Ok(None)
}

async fn divergent<'a>(
    session: &Session,
    parent: &SftpPath,
    children: &Children<'a>,
    cancel: &AtomicBool,
) -> io::Result<Option<&'a Owner>> {
    let listed = read_names(session, parent, cancel).await?;
    if children.keys().all(|name| listed.contains(*name)) {
        return Ok(None);
    }
    let (known, unknown): (Vec<_>, Vec<_>) =
        children.keys().partition(|name| listed.contains(**name));
    let Some(occupied) = bracket(session, parent, &known, &unknown, cancel).await? else {
        return Ok(children.values().find_map(|child| child.held));
    };
    Ok(ambiguous(children, &listed, &occupied))
}

fn ambiguous<'a>(
    children: &Children<'a>,
    listed: &HashSet<Vec<u8>>,
    occupied: &HashSet<&[u8]>,
) -> Option<&'a Owner> {
    // Count opposing names once. An exact shared child is checked below,
    // not compared against itself as a divergent spelling.
    let mut present = 0;
    let mut nonliteral = 0;
    let mut vacant = 0;
    for (name, _) in children.iter().filter(|(_, child)| child.requested) {
        if occupied.contains(*name) {
            present += 1;
            nonliteral += usize::from(!listed.contains(*name));
        } else {
            vacant += 1;
        }
    }
    children.iter().find_map(|(name, child)| {
        let owner = child.held?;
        let same = usize::from(child.requested);
        let possible = if listed.contains(*name) {
            nonliteral > 0
        } else if occupied.contains(*name) {
            present > same
        } else {
            vacant > same
        };
        possible.then_some(owner)
    })
}

async fn read_names(
    session: &Session,
    parent: &SftpPath,
    cancel: &AtomicBool,
) -> io::Result<HashSet<Vec<u8>>> {
    let mut ancestors = vec![parent.clone()];
    while let Some(path) = ancestors.last().and_then(SftpPath::parent) {
        ancestors.push(path);
    }
    let raw: Vec<_> = ancestors.iter().rev().map(SftpPath::as_bytes).collect();
    cancellable(cancel, |signal| {
        session.check_sftp_directories(&raw, signal)
    })
    .await?;
    match cancellable(cancel, |signal| {
        session.list_sftp_operation(parent.as_bytes(), signal)
    })
    .await
    {
        Ok((_, entries)) => {
            listed_sftp_names(parent, entries.map(|child| Entry::from_sftp(child, 0)))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.detail))
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(HashSet::new())
        }
        Err(error) => Err(error),
    }
}

// Keep the absence observations strictly between matching observations of
// every occupied spelling. A nonliteral spelling may itself be occupied.
async fn bracket<'a>(
    session: &Session,
    parent: &SftpPath,
    known: &[&'a [u8]],
    unknown: &[&'a [u8]],
    cancel: &AtomicBool,
) -> io::Result<Option<HashSet<&'a [u8]>>> {
    let mut present = known.to_vec();
    let mut before = observe(session, parent, known, cancel).await?;
    let mut absent = Vec::new();
    for (&name, attrs) in unknown
        .iter()
        .zip(observe(session, parent, unknown, cancel).await?)
    {
        if attrs.is_some() {
            present.push(name);
            before.push(attrs);
        } else {
            absent.push(name);
        }
    }
    if present.len() > known.len() {
        // The first round discovered occupants, so only now can we prove absence.
        let checked = observe(session, parent, &absent, cancel).await?;
        if checked.iter().any(Option::is_some) {
            return Ok(None);
        }
    }
    let after = observe(session, parent, &present, cancel).await?;
    let stable = before.iter().zip(&after).all(|(a, b)| {
        a.as_ref()
            .zip(b.as_ref())
            .is_some_and(|(a, b)| same_named_entry(a, b))
    });
    Ok(stable.then(|| present.into_iter().collect()))
}

async fn observe(
    session: &Session,
    parent: &SftpPath,
    names: &[&[u8]],
    cancel: &AtomicBool,
) -> io::Result<Vec<Option<FileAttributes>>> {
    let mut results = Vec::with_capacity(names.len());
    // Limit each timed Browse scope; Session pipelines four lookups at a time.
    for chunk in names.chunks(512) {
        crate::fs::check_cancelled(cancel)?;
        let paths = chunk
            .iter()
            .map(|name| parent.child(name))
            .collect::<io::Result<Vec<_>>>()?;
        let raw: Vec<_> = paths.iter().map(SftpPath::as_bytes).collect();
        let observations =
            cancellable(cancel, |signal| session.lstat_sftp_group(&raw, signal)).await?;
        for result in observations {
            results.push(match result {
                Ok(attrs) => Some(attrs),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            });
        }
    }
    if results.len() != names.len() {
        return Err(io::Error::other("Incomplete SSH claim observations"));
    }
    Ok(results)
}
