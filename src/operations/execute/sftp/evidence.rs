use super::*;

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) fn session_for(&self, path: &SftpPath) -> &T {
        let destination = self
            .plan
            .sftp
            .as_ref()
            .and_then(|plan| plan.destination.as_ref());
        match self.destination_session {
            Some(session) if destination.is_some_and(|root| root.same_endpoint(path)) => session,
            _ => self.session,
        }
    }

    pub(super) async fn inspect(&mut self, path: &OperationPath) -> Result<Option<Item>> {
        match path {
            OperationPath::Local(path) => {
                Ok(safety::existing(path)?.map(|entry| Item::local(path, entry)))
            }
            OperationPath::Sftp(path) => match self.session_for(path).stat(path.as_bytes()).await {
                Ok(attrs) => Ok(Some(Item::remote(path, attrs))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(self.remote_error(error)),
            },
        }
    }

    pub(super) async fn inspect_source(&mut self, path: &OperationPath) -> Result<Item> {
        let mut item = self
            .inspect(path)
            .await?
            .ok_or_else(|| safety::changed("Approved source is missing"))?;
        if let OperationPath::Sftp(path) = path
            && item.entry.kind == EntryKind::Link
        {
            let target = self
                .session_for(path)
                .read_link(path.as_bytes())
                .await
                .map_err(|error| self.remote_error(error))?;
            item.link_target = Some(target);
        }
        Ok(item)
    }

    pub(super) async fn validate(&mut self, item: &Item, contents: bool) -> Result<()> {
        match &item.path {
            OperationPath::Local(_) => safety::revalidate(&item.entry, contents),
            OperationPath::Sftp(path) => {
                let current = self
                    .inspect(&item.path)
                    .await?
                    .ok_or_else(|| safety::changed("Remote entry disappeared"))?;
                let expected = item.attributes.as_ref().expect("remote entry");
                let actual = current.attributes.as_ref().expect("remote entry");
                let same = if contents {
                    same_named_entry(expected, actual)
                } else {
                    same_named_permissions(expected, actual)
                };
                if !same {
                    return Err(safety::changed("Remote entry changed"));
                }
                if let Some(expected) = &item.link_target {
                    let target = self
                        .session_for(path)
                        .read_link(path.as_bytes())
                        .await
                        .map_err(|error| self.remote_error(error))?;
                    if &target != expected {
                        return Err(safety::changed("Remote symlink target changed"));
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) async fn check_parents(&mut self, path: &OperationPath) -> Result<()> {
        match path {
            OperationPath::Local(path) => Parents::capture(path)?.validate(),
            OperationPath::Sftp(path) => {
                let mut parent = path.parent();
                while let Some(directory) = parent {
                    self.check_cancel()?;
                    let attrs = self
                        .session_for(&directory)
                        .stat(directory.as_bytes())
                        .await
                        .map_err(|error| self.remote_error(error))?;
                    if attrs.file_type() != FileType::Dir {
                        return Err(safety::changed(
                            "Remote transfer ancestor is no longer a directory",
                        ));
                    }
                    parent = directory.parent();
                }
                Ok(())
            }
        }
    }
}
