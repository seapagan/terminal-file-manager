use super::{
    super::Item,
    publication::{abort_upload, publish_upload, verified_upload},
    upload::*,
    *,
};

pub(in crate::operations::execute::sftp) async fn copy(
    worker: &mut Worker<'_>,
    source: &Item,
    destination: &SftpPath,
    previous: Option<&FileAttributes>,
    streamed: bool,
    result: &mut EntryResult,
) -> safety::Result<Uploaded> {
    let mut session = super::transport::SessionTransport {
        source: worker.session,
        scope: None,
        destination: worker.destination_session.map(|session| {
            (
                session,
                worker
                    .plan
                    .sftp
                    .as_ref()
                    .and_then(|plan| plan.destination.as_ref())
                    .expect("relay destination"),
            )
        }),
    };
    copy_leaf(
        worker,
        &mut session,
        source,
        destination,
        (previous, streamed),
        result,
    )
    .await
}

async fn copy_leaf(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &Item,
    destination: &SftpPath,
    (previous, streamed): (Option<&FileAttributes>, bool),
    result: &mut EntryResult,
) -> safety::Result<Uploaded> {
    let OperationPath::Sftp(from) = &source.path else {
        return Err(unsupported("Same-endpoint copy requires an SFTP source"));
    };
    fs::check_cancelled(worker.cancel())?;
    let (stage, evidence) = stage_copy(
        worker,
        transport,
        source,
        from,
        destination,
        streamed,
        result,
    )
    .await?;
    if let Err(error) = approve_copy(worker, transport, source, from, &stage, previous).await {
        return Err(abort_upload(stage, evidence, result, error).await);
    }
    let mode = previous.map_or(SftpCommit::Publish, |_| SftpCommit::Replace);
    let attributes = publish_upload(
        worker,
        transport,
        stage,
        destination,
        mode,
        result,
        (evidence, source.link_target.as_ref()),
    )
    .await?;
    if source.link_target.is_none() {
        report_upload_atime(&source.entry, &attributes, result);
    }
    Ok(Uploaded {
        attributes,
        link_target: source.link_target.clone(),
    })
}

async fn stage_copy<T: Transport>(
    worker: &mut impl JobContext,
    transport: &mut T,
    source: &Item,
    from: &SftpPath,
    destination: &SftpPath,
    streamed: bool,
    result: &mut EntryResult,
) -> safety::Result<(T::Stage, SftpRecovery)> {
    if let Some(target) = &source.link_target {
        require_link_checksum_supported(worker)?;
        return stage_link_upload(worker, transport, destination, target, result).await;
    }
    if source.entry.kind != EntryKind::File {
        return Err(unsupported("Unsupported SFTP copy entry"));
    }
    let expected = source.attributes.as_ref().expect("remote source");
    let options = upload_options(&source.entry, worker.checksum(), result);
    let path = reserve_stage(worker, transport, destination)?;
    let stage = transport
        .stage_remote(
            from,
            expected,
            (destination, &path),
            options,
            streamed,
            worker.cancel(),
        )
        .await
        .map_err(|failure| record_stage_failure(worker, destination, failure, result))?;
    result.bytes = stage.attributes().size.unwrap_or_default();
    let verification = stage.verification();
    result.checksum_verified = verification.checksum_verified;
    if !verification.metadata_supported {
        note(
            result,
            "The server does not support the requested file metadata.",
        );
    }
    let evidence = verified_upload(worker, path, result);
    Ok((stage, evidence))
}

async fn approve_copy(
    worker: &mut impl JobContext,
    transport: &mut impl Transport,
    source: &Item,
    path: &SftpPath,
    stage: &impl UploadStage,
    previous: Option<&FileAttributes>,
) -> safety::Result<()> {
    if !stage.approves(previous) {
        return Err(safety::changed("SFTP destination changed since approval"));
    }
    fs::check_cancelled(worker.cancel())?;
    check_remote_parents(worker, transport, path).await?;
    let observed = transport
        .stat(path)
        .await
        .map_err(|error| worker.remote_error(error))?;
    if !same_named_entry(
        source.attributes.as_ref().expect("remote source"),
        &observed,
    ) {
        return Err(safety::changed("SFTP source changed after staging"));
    }
    if let Some(expected) = &source.link_target
        && &transport
            .read_link(path)
            .await
            .map_err(|error| worker.remote_error(error))?
            != expected
    {
        return Err(safety::changed(
            "SFTP source symlink target changed after staging",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
