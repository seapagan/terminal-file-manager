use super::{EntryResult, Outcome, Plan, Record};

pub(in crate::operations) fn unsuccessful(plan: &Plan, outcome: Outcome, detail: &str) -> Record {
    let entries = if plan.operation.creates_entry() {
        plan.creation_result().into_iter().collect()
    } else {
        plan.operands
            .iter()
            .filter_map(|entry| {
                let mut result = EntryResult::new(plan.operation_source(entry).ok()?, entry.kind);
                result.destination = if plan.sftp.is_some() {
                    plan.operation_target(entry).ok().flatten()
                } else {
                    plan.destination.clone().map(Into::into)
                };
                Some(result)
            })
            .collect()
    };
    let mut record = Record { entries };
    for entry in &mut record.entries {
        entry.outcome = outcome;
        entry.detail = detail.into();
    }
    record
}
