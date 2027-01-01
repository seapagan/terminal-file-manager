use super::{Job, Outcome};

/// Compact final-record presentation. Rebuilt on each finish, including reconciliation.
#[derive(Clone)]
pub struct JobSummary {
    pub(crate) counts: String,
    pub(crate) all_completed: Option<usize>,
    pub(crate) groups: Vec<(Outcome, String, usize)>,
    pub(crate) omitted_groups: usize,
    pub(crate) roots: Vec<Option<Outcome>>,
    pub(crate) sftp_stage_pending: bool,
    pub(crate) reconcilable: bool,
    pub(crate) incident: bool,
}

impl JobSummary {
    pub(crate) fn new(job: &Job) -> Self {
        let record = job.record.as_deref();
        let mut outcomes: std::collections::HashMap<_, _> = job
            .plan
            .operands
            .iter()
            .map(|operand| (operand_key(operand), None))
            .collect();
        if let Some(record) = record {
            for entry in &record.entries {
                if let Some(outcome) = outcomes.get_mut(&entry.source.source_key()) {
                    *outcome = Some(entry.outcome);
                }
            }
        }
        let roots = job
            .plan
            .operands
            .iter()
            .map(|operand| outcomes[&operand_key(operand)])
            .collect();
        let groups = record.map_or_else(Vec::new, |record| record.failure_groups());
        Self {
            counts: super::counts_summary(job),
            all_completed: record
                .filter(|r| {
                    !r.entries.is_empty()
                        && r.entries.iter().all(|e| e.outcome == Outcome::Completed)
                })
                .map(|r| r.entries.len()),
            // Summary stays compact even with unique errors; Evidence retains every detail.
            omitted_groups: groups.len().saturating_sub(8),
            groups: groups
                .into_iter()
                .take(8)
                .map(|(outcome, detail, count)| (outcome, detail.to_owned(), count))
                .collect(),
            roots,
            reconcilable: record.is_some_and(super::Record::reconcilable),
            sftp_stage_pending: record
                .is_some_and(|record| record.retained_sftp_stages().next().is_some()),
            incident: record.is_some_and(super::Record::incident),
        }
    }
}

fn operand_key(operand: &crate::fs::Entry) -> (Option<&std::path::Path>, Option<&[u8]>) {
    (
        operand.native_path().map(std::path::PathBuf::as_path),
        operand.remote_path(),
    )
}

impl Job {
    pub(crate) fn presentation(&self) -> std::borrow::Cow<'_, JobSummary> {
        self.presentation.as_ref().map_or_else(
            || std::borrow::Cow::Owned(JobSummary::new(self)),
            std::borrow::Cow::Borrowed,
        )
    }
}
