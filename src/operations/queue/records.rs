use super::{EntryResult, Outcome, Plan, Record};

pub(in crate::operations) fn unsuccessful(plan: &Plan, outcome: Outcome, detail: &str) -> Record {
    let mut record = Record {
        entries: plan
            .operands
            .iter()
            .filter_map(|entry| {
                let (source, destination) = if plan.sftp.is_some() {
                    (
                        plan.operation_source(entry).ok()?,
                        plan.operation_target(entry).ok().flatten(),
                    )
                } else {
                    (
                        entry.local_path().clone().into(),
                        plan.destination.clone().map(Into::into),
                    )
                };
                Some(EntryResult {
                    recovery: None,
                    trash: None,
                    source,
                    destination,
                    kind: entry.kind,
                    outcome,
                    bytes: 0,
                    checksum_verified: false,
                    destination_committed: false,
                    created_directory: false,
                    detail: detail.into(),
                })
            })
            .collect(),
    };
    if record.entries.is_empty() {
        record.entries.push(EntryResult {
            recovery: None,
            trash: None,
            source: plan.destination.clone().unwrap_or_default().into(),
            destination: plan.destination.clone().map(Into::into),
            kind: crate::fs::EntryKind::Directory,
            outcome,
            bytes: 0,
            checksum_verified: false,
            destination_committed: false,
            created_directory: false,
            detail: detail.into(),
        });
    }
    record
}
