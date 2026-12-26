use super::*;

impl Plan {
    /// Reuse the original route and authenticated endpoint identities.
    pub(crate) fn approve_sftp_retry(
        self,
        pool: &crate::workers::Pool,
    ) -> io::Result<operations::SftpApproval> {
        let route = self
            .sftp
            .as_ref()
            .ok_or_else(|| invalid("Missing SFTP route"))?;
        if route.route == SftpRoute::Standalone {
            return self.approve_sftp_mutation(pool);
        }
        let leases = [route.source.as_ref(), route.destination.as_ref()]
            .into_iter()
            .flatten()
            .take(if route.route == SftpRoute::Relay {
                2
            } else {
                1
            })
            .map(|path| approved_lease(path, pool))
            .collect::<io::Result<Vec<_>>>()?;
        let lease = leases
            .first()
            .ok_or_else(|| invalid("Missing SFTP retry endpoint"))?;
        self.validate_sftp_route(
            route.route,
            route.options,
            copy_advertised(lease.capabilities()),
        )?;
        approve_sftp(self, leases, pool)
    }

    pub(in crate::operations::plan) fn retry_sftp(
        &self,
        record: &operations::Record,
    ) -> io::Result<Self> {
        if record.unresolved() {
            return Err(invalid("Outcome unknown; reconcile before retry"));
        }
        let completed = completed_sources(record);
        let operands = self.remaining_sftp_operands(&completed)?;
        let mut retry = self.clone();
        retry.preview = None;
        retry.retrying = true;
        retry.operands = operands.into_iter().cloned().collect();
        retry
            .completed_transfers
            .extend(completed.into_iter().cloned());
        if self.sftp_mutation_root().is_none() {
            retry.retain_transfer_targets(record);
            retry
                .retry_stages
                .extend(record.retained_sftp_stages().cloned());
        }
        Ok(retry)
    }

    fn retain_transfer_targets(&mut self, record: &operations::Record) {
        for entry in &record.entries {
            let Some(path) = &entry.destination else {
                continue;
            };
            if entry.destination_committed {
                self.committed_destinations.insert(path.clone());
            }
            if self.completed_transfers.contains(&entry.source) {
                self.retry_targets.remove(&entry.source);
                continue;
            }
            let target = self
                .retry_targets
                .entry(entry.source.clone())
                .or_insert_with(|| RetryTarget {
                    path: path.clone(),
                    directory: None,
                });
            if target.directory.is_none() || entry.retry_directory.is_some() {
                target.path.clone_from(path);
                target.directory.clone_from(&entry.retry_directory);
            }
        }
    }

    pub(in crate::operations::plan) fn sftp_retry_eligibility(
        &self,
        record: &operations::Record,
    ) -> io::Result<()> {
        self.remaining_sftp_operands(&completed_sources(record))
            .map(|_| ())
    }

    fn remaining_sftp_operands(
        &self,
        complete: &HashSet<&OperationPath>,
    ) -> io::Result<Vec<&Entry>> {
        let mut remaining = Vec::new();
        for entry in &self.operands {
            let source = self.operation_source(entry)?;
            if !self.already_transferred(&source) && !complete.contains(&source) {
                remaining.push(entry);
            }
        }
        if remaining.is_empty() {
            return Err(invalid("No incomplete SFTP operands to retry"));
        }
        Ok(remaining)
    }

    pub(in crate::operations) fn retained_directory(
        &self,
        source: &OperationPath,
        destination: &OperationPath,
    ) -> Option<&operations::RetryDirectory> {
        let target = self.retry_targets.get(source)?;
        (target.path == *destination)
            .then_some(target.directory.as_deref())
            .flatten()
    }

    pub(in crate::operations) fn already_transferred(&self, path: &OperationPath) -> bool {
        self.completed_transfers.contains(path)
    }
}

fn completed_sources(record: &operations::Record) -> HashSet<&OperationPath> {
    record
        .entries
        .iter()
        .filter_map(|entry| {
            (entry.outcome.successful()
                || (entry.kind != crate::fs::EntryKind::Directory
                    && (entry.destination_committed
                        || entry.outcome == operations::Outcome::CopiedSourceRetained)))
                .then_some(&entry.source)
        })
        .collect()
}
