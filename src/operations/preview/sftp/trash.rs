use super::{Plan, Preview, Result, Scan, SftpPath, destructive_roots, invalid, scoped};
use crate::{
    operations::{
        Operation,
        trash::{ApprovedTrash, qualification},
    },
    ssh::Session,
};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, atomic::AtomicBool},
};

pub(in crate::operations::preview) type TrashInventory = BTreeMap<Vec<u8>, ApprovedTrash>;

pub(in crate::operations) enum TrashPreparation<T = Preview> {
    Ready(T),
    Unavailable(String),
}

impl Preview {
    pub(in crate::operations) async fn capture_sftp_trash(
        plan: &Plan,
        session: &Session,
        cancel: &AtomicBool,
    ) -> Result<TrashPreparation> {
        if plan.operation != Operation::Trash {
            return Err(invalid("SFTP Trash preview requires a Trash plan").into());
        }
        plan.validate_sftp_mutation()?;
        let roots = destructive_roots(plan)?;
        match qualify_pairs(session, &roots, cancel).await? {
            TrashPreparation::Ready(pairs) => {
                let mut preview = scoped(session, cancel, async |wire| {
                    Self::capture_roots(plan, &roots, wire, cancel).await
                })
                .await??;
                preview.trash = Some(Arc::new(pairs));
                Ok(TrashPreparation::Ready(preview))
            }
            TrashPreparation::Unavailable(reason) => {
                check_selected_roots(session, &roots, plan.retrying, cancel).await?;
                Ok(TrashPreparation::Unavailable(reason))
            }
        }
    }

    /// Exact frozen Trash operands for an approved root and authenticated namespace.
    pub(in crate::operations) fn sftp_trash(&self, root: &SftpPath) -> Option<&ApprovedTrash> {
        self.sftp_entries(root)?;
        self.trash.as_deref()?.get(root.as_bytes())
    }

    pub(in crate::operations) fn is_sftp_trash_preview(&self) -> bool {
        self.trash.is_some()
    }
}

async fn check_selected_roots(
    session: &Session,
    roots: &[(SftpPath, &crate::fs::Entry)],
    retrying: bool,
    cancel: &AtomicBool,
) -> Result<()> {
    scoped(session, cancel, async |wire| {
        let mut scan = Scan {
            session: wire,
            cancel,
            classify: super::safety::Failure::from,
        };
        for (root, approved) in roots {
            scan.approved_root(root, Some((approved, retrying))).await?;
        }
        Ok(())
    })
    .await?
}

async fn qualify_pairs(
    session: &Session,
    roots: &[(SftpPath, &crate::fs::Entry)],
    cancel: &AtomicBool,
) -> Result<TrashPreparation<TrashInventory>> {
    let environment = match session.trash_environment(cancel).await {
        Ok(environment) => environment,
        Err(error) => return qualification_failure(error, cancel),
    };
    let mut namespace = match qualification::Namespace::capture(session, &environment, cancel).await
    {
        Ok(namespace) => namespace,
        Err(error) => return qualification_failure(error, cancel),
    };
    let mut pairs = BTreeMap::new();
    for (root, _) in roots {
        crate::fs::check_cancelled(cancel)?;
        let store = match namespace.qualify(session, root, &environment, cancel).await {
            Ok(store) => store,
            Err(error) => return qualification_failure(error, cancel),
        };
        let approved = store.approve_pair(root)?;
        validate_pair(root, &approved, roots)?;
        pairs.insert(root.as_bytes().to_vec(), approved);
    }
    validate_recovery_paths(&pairs)?;
    crate::fs::check_cancelled(cancel)?;
    Ok(TrashPreparation::Ready(pairs))
}

fn qualification_failure(
    error: io::Error,
    cancel: &AtomicBool,
) -> Result<TrashPreparation<TrashInventory>> {
    if error.kind() == io::ErrorKind::Unsupported {
        crate::fs::check_cancelled(cancel)?;
        return Ok(TrashPreparation::Unavailable(error.to_string()));
    }
    Err(error.into())
}

fn validate_pair(
    source: &SftpPath,
    pair: &ApprovedTrash,
    roots: &[(SftpPath, &crate::fs::Entry)],
) -> io::Result<()> {
    if &pair.source != source || pair.payload.overlaps(&pair.info) {
        return Err(invalid(
            "SFTP Trash pair does not match its approved source and paths",
        ));
    }
    for path in [&pair.store.root].into_iter().chain(&pair.store.missing) {
        validate_store_path(source, path, roots)?;
    }
    for path in [&pair.payload, &pair.info] {
        let parent = path
            .parent()
            .ok_or_else(|| invalid("SFTP Trash path has no parent"))?;
        validate_store_path(source, &parent, roots)?;
    }
    Ok(())
}

fn validate_recovery_paths(pairs: &TrashInventory) -> io::Result<()> {
    let mut paths: Vec<_> = pairs
        .values()
        .flat_map(|pair| [&pair.payload, &pair.info])
        .collect();
    paths.sort_unstable_by(|a, b| a.component_order(b));
    if paths.windows(2).any(|pair| pair[0].overlaps(pair[1])) {
        return Err(invalid(
            "SFTP Trash preview contains overlapping recovery paths",
        ));
    }
    Ok(())
}

fn validate_store_path(
    source: &SftpPath,
    path: &SftpPath,
    roots: &[(SftpPath, &crate::fs::Entry)],
) -> io::Result<()> {
    if !path.same_endpoint(source) {
        return Err(invalid(
            "SFTP Trash path differs from the approved namespace",
        ));
    }
    let index = roots.partition_point(|(root, _)| root.component_order(path).is_lt());
    if roots[index.saturating_sub(1)..(index + 1).min(roots.len())]
        .iter()
        .any(|(root, _)| root.overlaps(path))
    {
        return Err(invalid("SFTP Trash storage overlaps an approved source"));
    }
    Ok(())
}
