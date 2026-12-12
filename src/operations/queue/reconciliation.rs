use super::*;

impl Queue {
    /// Reinspect a stopped unknown job under the same retained claims and identity.
    ///
    /// # Errors
    /// Refuses active jobs, resolved records, a full queue or an unavailable coordinator.
    pub fn reconcile(&mut self, id: u64, plan: Plan, record: Record) -> io::Result<()> {
        if plan.sftp.is_some() {
            return Err(super::super::plan::invalid(
                "SFTP reconciliation is unavailable",
            ));
        }
        self.enqueue_reconciliation(id, plan, record, Vec::new(), None)
    }

    /// Inspect retained SFTP evidence using matching trusted connections from the worker pool.
    ///
    /// # Errors
    /// Refuses jobs without remote evidence, an unavailable executor or a full queue.
    pub fn reconcile_sftp(
        &mut self,
        id: u64,
        plan: Plan,
        record: Record,
        pool: &crate::workers::Pool,
    ) -> io::Result<()> {
        if plan.sftp.is_none()
            || !record
                .entries
                .iter()
                .any(super::super::recovery::unresolved_sftp)
        {
            return Err(super::super::plan::invalid("No unresolved SFTP evidence"));
        }
        let runtime = pool
            .operation_runtime()
            .ok_or_else(|| io::Error::other("SSH worker runtime unavailable"))?;
        self.enqueue_reconciliation(id, plan, record, pool.operation_leases(), Some(runtime))
    }

    fn enqueue_reconciliation(
        &mut self,
        id: u64,
        plan: Plan,
        record: Record,
        leases: Vec<Arc<crate::workers::Connection>>,
        inspection_runtime: Option<tokio::runtime::Handle>,
    ) -> io::Result<()> {
        if self.tokens.contains_key(&id)
            || !record.reconcilable()
            || self.tokens.len() >= self.admission_limit
        {
            return Err(io::Error::other(
                "Only a stopped unknown job can be reconciled",
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.sender
            .try_send(Submission {
                id,
                plan,
                leases,
                options: Options::default(),
                cancel: cancel.clone(),
                preview: false,
                reconciliation: Some(record),
                inspection_runtime,
            })
            .map_err(|_| io::Error::other("Operation queue unavailable"))?;
        self.tokens.insert(id, cancel);
        Ok(())
    }
}
