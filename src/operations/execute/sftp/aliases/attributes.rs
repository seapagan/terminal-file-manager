use super::*;

// A source plus outputs share two four-request windows with the occupant.
const MAX_COMPARISONS: usize = 7;

impl<T: TransferTransport> Worker<'_, T> {
    pub(in crate::operations::execute::sftp) async fn fresh_alias_evidence(
        &mut self,
        previous: &Item,
        source: Option<&Item>,
    ) -> Result<Evidence> {
        let Some(occupant) =
            remote_leaf(previous).filter(|_| self.plan.operation != Operation::Rename)
        else {
            return Ok(Evidence::default());
        };
        let source = comparable_source(source, occupant);
        let outputs = self
            .committed_destinations
            .comparable_outputs(occupant, source.is_some())
            .map(<[_]>::to_vec);
        if source.is_none() && outputs.as_ref().is_none_or(Vec::is_empty) {
            return Ok(Evidence {
                source_distinct: false,
                unresolved: outputs.map(|_| Vec::new()),
            });
        }
        let mut paths = vec![occupant.as_bytes()];
        paths.extend(source.iter().map(|(path, _)| path.as_bytes()));
        paths.extend(outputs.iter().flatten().map(SftpPath::as_bytes));
        let mut observations = self.read_alias_attributes(occupant, &paths).await?;
        let current = self.require_current_attributes(&mut observations, previous)?;
        let source_distinct = if let Some((_, source)) = source {
            let source = self.require_current_attributes(&mut observations, source)?;
            attributes_differ(&source, &current)
        } else {
            false
        };
        let unresolved = outputs
            .map(|outputs| self.unresolved_outputs(outputs, observations, &current))
            .transpose()?;
        Ok(Evidence {
            source_distinct,
            unresolved,
        })
    }

    async fn read_alias_attributes(
        &mut self,
        occupant: &SftpPath,
        paths: &[&[u8]],
    ) -> Result<std::vec::IntoIter<io::Result<FileAttributes>>> {
        self.check_cancel()?;
        let results = cancellable(self.cancel, |cancelled| {
            self.endpoints
                .for_path(occupant)
                .stat_group(paths, cancelled)
        })
        .await
        .map_err(|error| self.remote_error(error))?;
        if results.len() != paths.len() {
            return Err(invalid("Incomplete SFTP alias attribute observations").into());
        }
        self.check_cancel()?;
        Ok(results.into_iter())
    }

    fn require_current_attributes(
        &mut self,
        observations: &mut impl Iterator<Item = io::Result<FileAttributes>>,
        expected: &Item,
    ) -> Result<FileAttributes> {
        let current = observations
            .next()
            .expect("checked observation count")
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    safety::changed("Approved SFTP entry disappeared during alias qualification")
                } else {
                    self.remote_error(error)
                }
            })?;
        if !same_named_entry(
            expected.attributes.as_ref().expect("remote entry"),
            &current,
        ) {
            return Err(safety::changed(
                "Approved SFTP entry changed during alias qualification",
            ));
        }
        Ok(current)
    }

    fn unresolved_outputs(
        &mut self,
        outputs: Vec<SftpPath>,
        observations: impl Iterator<Item = io::Result<FileAttributes>>,
        occupant: &FileAttributes,
    ) -> Result<Vec<SftpPath>> {
        let mut unresolved = Vec::new();
        for (path, observation) in outputs.into_iter().zip(observations) {
            match observation {
                Ok(attributes) if attributes_differ(&attributes, occupant) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) if !unavailable(&error) => return Err(self.remote_error(error)),
                _ => unresolved.push(path),
            }
        }
        Ok(unresolved)
    }
}

impl Publications {
    fn comparable_outputs(&self, occupant: &SftpPath, has_source: bool) -> Option<&[SftpPath]> {
        let outputs = self
            .remote_depths
            .get(&occupant.depth())
            .map_or(&[][..], Vec::as_slice);
        if outputs.len() + usize::from(has_source) > MAX_COMPARISONS
            || outputs.iter().any(|output| !output.same_endpoint(occupant))
        {
            return None;
        }
        Some(outputs)
    }
}

fn comparable_source<'a>(
    source: Option<&'a Item>,
    occupant: &SftpPath,
) -> Option<(&'a SftpPath, &'a Item)> {
    let source = source?;
    let path = remote_leaf(source)?;
    (path.same_endpoint(occupant) && path.depth() == occupant.depth()).then_some((path, source))
}

fn remote_leaf(item: &Item) -> Option<&SftpPath> {
    let OperationPath::Sftp(path) = &item.path else {
        return None;
    };
    supported_kind(item.attributes.as_ref()?.file_type()).then_some(path)
}

fn supported_kind(kind: FileType) -> bool {
    matches!(kind, FileType::File | FileType::Symlink)
}

fn attributes_differ(left: &FileAttributes, right: &FileAttributes) -> bool {
    supported_kind(left.file_type())
        && supported_kind(right.file_type())
        && (left.file_type() != right.file_type()
            || left.size.zip(right.size).is_some_and(|(a, b)| a != b)
            || left.mtime.zip(right.mtime).is_some_and(|(a, b)| a != b))
}

pub(super) fn unavailable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
    )
}
