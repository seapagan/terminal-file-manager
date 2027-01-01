use super::*;

impl<T: TransferTransport> Worker<'_, T> {
    pub(in crate::operations::execute::sftp) async fn check_retry_sources(&mut self) -> Result<()> {
        let plan = self.plan;
        if plan.retry_stages.is_empty() {
            return Ok(());
        }
        let mut observed = HashMap::new();
        for entry in &plan.operands {
            let OperationPath::Sftp(source) = plan.operation_source(entry)? else {
                continue;
            };
            for stage in plan
                .retry_stages
                .iter()
                .filter(|stage| source.shares_service(stage))
            {
                if !source.same_endpoint(stage)
                    || self
                        .retry_paths_overlap(stage, &source, &mut observed)
                        .await?
                {
                    return Err(protected_stage(stage));
                }
            }
        }
        Ok(())
    }

    pub(in crate::operations::execute::sftp) async fn check_retry_reservation(
        &mut self,
        destination: &OperationPath,
    ) -> Result<()> {
        let OperationPath::Sftp(path) = destination else {
            return Ok(());
        };
        if self
            .plan
            .retry_stages
            .iter()
            .any(|stage| path.shares_service(stage))
        {
            let occupied = self.inspect(destination).await?.is_some();
            self.check_retry_destination(destination, occupied, false)
                .await?;
        }
        Ok(())
    }

    pub(in crate::operations::execute::sftp) async fn check_retry_destination(
        &mut self,
        path: &OperationPath,
        occupied: bool,
        retained_directory: bool,
    ) -> Result<()> {
        let OperationPath::Sftp(path) = path else {
            return Ok(());
        };
        let plan = self.plan;
        let mut observed = HashMap::new();
        for stage in plan
            .retry_stages
            .iter()
            .filter(|stage| path.shares_service(stage))
        {
            if retained_directory && occupied && path.strict_ancestor_of(stage) {
                continue;
            }
            if self
                .retry_destination_overlaps(stage, path, occupied, &mut observed)
                .await?
            {
                return Err(protected_stage(stage));
            }
        }
        Ok(())
    }

    async fn retry_destination_overlaps(
        &mut self,
        stage: &SftpPath,
        path: &SftpPath,
        occupied: bool,
        observed: &mut HashMap<OperationPath, Option<HashSet<Vec<u8>>>>,
    ) -> Result<bool> {
        self.check_cancel()?;
        if !path.same_endpoint(stage) || path.overlaps(stage) {
            return Ok(true);
        }
        if !occupied
            && path.depth() <= stage.depth()
            && self
                .inspect(&OperationPath::Sftp(stage.clone()))
                .await?
                .is_some()
        {
            // Vacancy excludes the stage itself and its ancestors. Deeper paths
            // still need evidence about the spelling of their own ancestors.
            return Ok(false);
        }
        self.retry_paths_overlap(stage, path, observed).await
    }

    async fn retry_paths_overlap(
        &mut self,
        stage: &SftpPath,
        path: &SftpPath,
        observed: &mut HashMap<OperationPath, Option<HashSet<Vec<u8>>>>,
    ) -> Result<bool> {
        self.check_cancel()?;
        let stage = ancestry(&OperationPath::Sftp(stage.clone()));
        let path = ancestry(&OperationPath::Sftp(path.clone()));
        self.remote_ancestries_overlap(&stage, &path, observed)
            .await
    }
}

fn protected_stage(stage: &SftpPath) -> Failure {
    safety::changed(&format!(
        "Retry may overlap retained SSH stage {stage}; inspect the original job"
    ))
}
