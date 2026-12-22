use super::*;

impl<T: TransferTransport> Worker<'_, T> {
    pub(super) async fn require_unaliased(
        &mut self,
        source: &OperationPath,
        target: &OperationPath,
    ) -> Result<()> {
        same_endpoint::require_distinct(source, target)?;
        if self.remote_alias_overlap(source, target).await? {
            return Err(safety::changed(
                "SFTP source and destination resolve to the same entry or directory",
            ));
        }
        Ok(())
    }

    pub(super) async fn remote_alias_overlap(
        &mut self,
        source: &OperationPath,
        target: &OperationPath,
    ) -> Result<bool> {
        let (OperationPath::Sftp(from), OperationPath::Sftp(to)) = (source, target) else {
            return Ok(false);
        };
        if !from.shares_service(to) {
            return Ok(false);
        }
        let components = |path: &SftpPath| path.as_bytes().iter().filter(|&&b| b == b'/').count();
        let (from_depth, to_depth) = (components(from), components(to));
        let mut from = from.clone();
        let mut to = to.clone();
        for _ in to_depth..from_depth {
            from = from.parent().expect("remote source ancestor");
        }
        for _ in from_depth..to_depth {
            to = to.parent().expect("remote destination ancestor");
        }
        self.case_alias(&OperationPath::Sftp(from), &OperationPath::Sftp(to))
            .await
    }

    pub(super) async fn published_destination(&mut self, target: &OperationPath) -> Result<bool> {
        if self.committed_destinations.contains(target) {
            return Ok(true);
        }
        let candidates: Vec<_> = self
            .committed_destinations
            .iter()
            .filter(|path| possible_alias(path, target))
            .cloned()
            .collect();
        for path in candidates {
            if self.case_alias(&path, target).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn case_alias(&mut self, source: &OperationPath, target: &OperationPath) -> Result<bool> {
        if !possible_alias(source, target) {
            return Ok(false);
        }
        if self.inspect(source).await?.is_none() || self.inspect(target).await?.is_none() {
            return Ok(false);
        }
        // Existing lookups can both succeed while REALPATH preserves the input
        // spelling. Only the directory enumeration distinguishes the names.
        let (mut source, mut target) = (source.clone(), target.clone());
        while let (Some(from), Some(to)) = (parent(&source), parent(&target)) {
            if name(&source) != name(&target)
                && self.listed_as(&to, name(&source), name(&target)).await? == (true, true)
            {
                return Ok(false);
            }
            source = from;
            target = to;
        }
        Ok(true)
    }

    pub(super) async fn listed_as(
        &mut self,
        directory: &OperationPath,
        first: &[u8],
        second: &[u8],
    ) -> Result<(bool, bool)> {
        let mut present = (false, false);
        match directory {
            OperationPath::Local(path) => {
                for entry in fs::read_dir(path)? {
                    let name = entry?.file_name();
                    present.0 |= name.as_encoded_bytes() == first;
                    present.1 |= name.as_encoded_bytes() == second;
                }
            }
            OperationPath::Sftp(path) => {
                let entries = cancellable(self.cancel, |cancelled| {
                    self.endpoints
                        .for_path(path)
                        .list(path.as_bytes(), cancelled)
                })
                .await
                .map_err(|error| self.remote_error(error))?;
                for name in entries.filter_map(|(entry, _)| entry.remote.map(|entry| entry.name)) {
                    present.0 |= name.as_bytes() == first;
                    present.1 |= name.as_bytes() == second;
                }
            }
        }
        Ok(present)
    }
}

fn possible_alias(left: &OperationPath, right: &OperationPath) -> bool {
    match (left, right) {
        (OperationPath::Sftp(left), OperationPath::Sftp(right)) => {
            left.shares_service(right) && case_equivalent(left.as_bytes(), right.as_bytes())
        }
        (OperationPath::Local(left), OperationPath::Local(right)) => case_equivalent(
            left.as_os_str().as_encoded_bytes(),
            right.as_os_str().as_encoded_bytes(),
        ),
        _ => false,
    }
}

fn case_equivalent(left: &[u8], right: &[u8]) -> bool {
    left != right
        && (left.eq_ignore_ascii_case(right)
            || matches!((std::str::from_utf8(left), std::str::from_utf8(right)),
            (Ok(left), Ok(right))
                if left.chars().flat_map(char::to_lowercase).eq(right.chars().flat_map(char::to_lowercase))))
}

fn name(path: &OperationPath) -> &[u8] {
    match path {
        OperationPath::Local(path) => path
            .file_name()
            .map_or(b"", std::ffi::OsStr::as_encoded_bytes),
        OperationPath::Sftp(path) => path.filename(),
    }
}

fn parent(path: &OperationPath) -> Option<OperationPath> {
    match path {
        OperationPath::Local(path) => path
            .parent()
            .map(|parent| OperationPath::Local(parent.into())),
        OperationPath::Sftp(path) => path.parent().map(OperationPath::Sftp),
    }
}
