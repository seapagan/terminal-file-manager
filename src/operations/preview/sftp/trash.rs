use super::{Plan, Preview, Result, SftpPath, destructive_roots, invalid};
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
        let mut preview = Self::capture_remote_inventory(plan, session, cancel).await?;
        let roots = destructive_roots(plan)?;
        match qualify_pairs(session, &roots, cancel).await? {
            TrashPreparation::Ready(pairs) => {
                preview.trash = Some(Arc::new(pairs));
                Ok(TrashPreparation::Ready(preview))
            }
            TrashPreparation::Unavailable(reason) => Ok(TrashPreparation::Unavailable(reason)),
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

async fn qualify_pairs(
    session: &Session,
    roots: &[(SftpPath, &crate::fs::Entry)],
    cancel: &AtomicBool,
) -> Result<TrashPreparation<TrashInventory>> {
    let environment = match session.trash_environment(cancel).await {
        Ok(environment) => environment,
        Err(error) => return qualification_failure(error, cancel),
    };
    let mut pairs = BTreeMap::new();
    for (root, _) in roots {
        crate::fs::check_cancelled(cancel)?;
        let store = match qualification::qualify(session, root, &environment, cancel).await {
            Ok(store) => store,
            Err(error) => return qualification_failure(error, cancel),
        };
        let approved = store.approve_pair(root)?;
        validate_pair(root, &approved, roots, &pairs)?;
        pairs.insert(root.as_bytes().to_vec(), approved);
    }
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
    earlier: &BTreeMap<Vec<u8>, ApprovedTrash>,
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
        validate_recovery_path(source, path, roots, earlier)?;
    }
    Ok(())
}

fn validate_recovery_path(
    source: &SftpPath,
    path: &SftpPath,
    roots: &[(SftpPath, &crate::fs::Entry)],
    earlier: &TrashInventory,
) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("SFTP Trash path has no parent"))?;
    validate_store_path(source, &parent, roots)?;
    if earlier
        .values()
        .any(|prior| prior.payload.overlaps(path) || prior.info.overlaps(path))
    {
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
    if roots.iter().any(|(root, _)| root.overlaps(path)) {
        return Err(invalid("SFTP Trash storage overlaps an approved source"));
    }
    Ok(())
}
