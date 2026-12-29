use super::*;
use crate::operations::{self, preview::TrashPreparation};

pub(super) fn run(
    mut job: Submission,
    events: &mpsc::SyncSender<Message>,
    progress: &Mutex<Option<Event>>,
) -> Update {
    if let Some(record) = job.reconciliation.take() {
        let mut record = operations::reconcile(&job.plan, record, &job.cancel);
        if let Some(runtime) = &job.runtime {
            runtime.block_on(operations::recovery::inspect_sftp(
                &mut record,
                &job.leases,
                &job.cancel,
            ));
        }
        return Update::Finished { id: job.id, record };
    }
    if job.preview {
        return prepare(job);
    }
    if job.leases.iter().any(|lease| lease.is_closed()) {
        return Update::Finished {
            id: job.id,
            record: job.failed(
                Outcome::Failed,
                "Approved SSH connection closed before execution",
            ),
        };
    }
    let record = execute_job(&job, events, progress);
    Update::Finished { id: job.id, record }
}

fn prepare(mut job: Submission) -> Update {
    let preview = if job.plan.sftp.is_some() {
        prepare_sftp(&job)
    } else {
        job.plan
            .refresh_retry()
            .map_err(|error| operations::safety::changed(&error.to_string()))
            .and_then(|()| operations::Preview::capture(&job.plan, &job.cancel))
            .map(TrashPreparation::Ready)
    };
    match preview {
        Ok(TrashPreparation::Ready(preview)) => {
            job.plan.preview = Some(preview);
            Update::Preview {
                id: job.id,
                plan: Box::new(job.plan),
            }
        }
        Ok(TrashPreparation::Unavailable(reason)) => {
            Update::TrashUnavailable { id: job.id, reason }
        }
        Err(error) => job.fail(error.outcome, &error.detail),
    }
}

fn prepare_sftp(job: &Submission) -> operations::safety::Result<TrashPreparation> {
    let unavailable = || io::Error::other("Approved SSH preview connection unavailable");
    let runtime = job.runtime.as_ref().ok_or_else(unavailable)?;
    let root = job.plan.sftp_mutation_root().ok_or_else(unavailable)?;
    let connection = job
        .leases
        .iter()
        .find(|lease| root.matches_connection(lease))
        .ok_or_else(unavailable)?;
    if job.plan.operation == operations::Operation::Trash {
        return runtime.block_on(operations::Preview::capture_sftp_trash(
            &job.plan,
            connection,
            &job.cancel,
        ));
    }
    runtime
        .block_on(operations::Preview::capture_sftp_session(
            &job.plan,
            connection,
            &job.cancel,
        ))
        .map(TrashPreparation::Ready)
}

fn execute_job(
    job: &Submission,
    events: &mpsc::SyncSender<Message>,
    progress: &Mutex<Option<Event>>,
) -> Record {
    let notify = |event| match event {
        Event::OwnedStage { root, payload } => claim(job.id, root, payload, events, &job.cancel),
        Event::ReserveDestination(path) => {
            reserve_destination(job.id, path, 1, events, |inspection| {
                job.qualify_reservation(inspection)
            })
        }
        Event::ReserveStages { first, count } => reserve_destination(
            job.id,
            operations::OperationPath::Sftp(first),
            count,
            events,
            |inspection| job.qualify_reservation(inspection),
        ),
        Event::Conflict { .. } | Event::DestinationName { .. } => {
            conflict(job.id, event, events, &job.cancel)
        }
        Event::Progress { .. } => {
            *progress.lock().expect("owned progress") = Some(event);
            Decision::Skip
        }
    };
    if let Some(runtime) = &job.runtime {
        runtime.block_on(operations::execute::sftp::execute(
            &job.plan,
            job.options,
            &job.cancel,
            &job.leases,
            notify,
        ))
    } else {
        operations::execute(&job.plan, job.options, &job.cancel, notify)
    }
}

fn conflict(
    id: u64,
    event: Event,
    events: &mpsc::SyncSender<Message>,
    cancel: &AtomicBool,
) -> Decision {
    let (reply, response) = mpsc::sync_channel(1);
    if events
        .send(Message::Update(Update::Conflict { id, event, reply }))
        .is_err()
    {
        return Decision::Cancel;
    }
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Decision::Cancel;
        }
        match response.recv_timeout(Duration::from_millis(25)) {
            Ok(decision) => return decision,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Decision::Cancel,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn reserve_destination(
    id: u64,
    path: operations::OperationPath,
    count: usize,
    events: &mpsc::SyncSender<Message>,
    mut qualify: impl FnMut(operations::locks::remote::Inspection) -> io::Result<Evidence>,
) -> Decision {
    let mut evidence = Evidence::default();
    let mut siblings: Arc<[operations::SftpPath]> = Arc::default();
    loop {
        let result = request_reservation(id, &path, &siblings, evidence, events)
            .unwrap_or(Ok(Admission::Waiting));
        let next = match result {
            Ok(Admission::Granted) if siblings.is_empty() => return Decision::Replace,
            Ok(Admission::Granted) => return Decision::ReservedStages(siblings.to_vec()),
            Ok(Admission::Inspect(_)) if count > 1 && siblings.is_empty() => {
                // Only competing jobs need a batch. Claim actual random siblings
                // together; never reuse observations to approve a future name.
                stage_siblings(&path, count).map(|stages| {
                    siblings = stages;
                    Evidence::default()
                })
            }
            Ok(Admission::Inspect(inspection)) => qualify(inspection),
            Ok(Admission::Waiting) => return Decision::Cancel,
            Err(error) => Err(error),
        };
        evidence = match next {
            Ok(evidence) => evidence,
            Err(error) => return Decision::ReservationFailed(error.kind(), error.to_string()),
        };
    }
}

fn request_reservation(
    id: u64,
    path: &operations::OperationPath,
    siblings: &Arc<[operations::SftpPath]>,
    evidence: Evidence,
    events: &mpsc::SyncSender<Message>,
) -> Option<io::Result<Admission>> {
    let (accepted, response) = mpsc::sync_channel(1);
    events
        .send(Message::ReserveDestination {
            id,
            path: path.clone(),
            siblings: siblings.clone(),
            evidence,
            accepted,
        })
        .ok()?;
    response.recv().ok()
}

fn stage_siblings(
    first: &operations::OperationPath,
    count: usize,
) -> io::Result<Arc<[operations::SftpPath]>> {
    let operations::OperationPath::Sftp(first) = first else {
        return Err(io::Error::other("Expected an SSH stage"));
    };
    (1..count)
        .map(|_| {
            let raw = crate::ssh::private_sibling(first.as_bytes())
                .map_err(|_| io::Error::other("SFTP stage randomness unavailable"))?;
            first.raw_sibling(&raw)
        })
        .collect()
}

fn claim(
    id: u64,
    root: Box<crate::fs::Entry>,
    payload: Box<crate::fs::Entry>,
    events: &mpsc::SyncSender<Message>,
    cancel: &AtomicBool,
) -> Decision {
    let (accepted, response) = mpsc::sync_channel(1);
    if events
        .send(Message::Claim {
            id,
            root,
            payload,
            accepted,
        })
        .is_err()
    {
        return Decision::Cancel;
    }
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Decision::Cancel;
        }
        match response.recv_timeout(Duration::from_millis(25)) {
            Ok(true) => return Decision::Skip,
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => return Decision::Cancel,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests;
