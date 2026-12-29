use super::*;
use crate::operations::{
    SftpPath,
    execute::sftp::{cancellable, connection_failed},
    locks::remote::{Inspection, Scope},
};

mod namespace;

#[derive(Default)]
pub(super) struct Qualification {
    pending: Option<Pending>,
    deferred: bool,
}

struct Pending {
    evidence: Evidence,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<io::Result<Option<(u64, SftpPath)>>>,
}

impl Drop for Qualification {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Qualification {
    fn poll(&mut self, coordinator: &Coordinator, available: bool) -> io::Result<Option<Evidence>> {
        if self.deferred && !available {
            return Ok(None);
        }
        let mut evidence = Evidence::default();
        if let Some(pending) = self.pending.take() {
            if !pending.evidence.current(coordinator) {
                pending.cancel.store(true, Ordering::Relaxed);
                return Ok(Some(evidence));
            }
            match pending.result.try_recv() {
                Ok(result) => {
                    evidence = pending.evidence;
                    evidence.observation = Ok(result?);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.pending = Some(pending);
                    return Ok(None);
                }
                Err(mpsc::TryRecvError::Disconnected) => return Err(stopped()),
            }
        }
        Ok(Some(evidence))
    }
}

impl Submission {
    pub(super) fn qualifying(&self) -> bool {
        self.qualification.pending.is_some()
    }

    pub(super) fn admit(
        &mut self,
        coordinator: &mut Coordinator,
        available: bool,
    ) -> io::Result<bool> {
        if self.reconciliation.is_some() {
            return coordinator.resume(self.id);
        }
        let Some(evidence) = self.qualification.poll(coordinator, available)? else {
            return Ok(false);
        };
        self.qualification.deferred = false;
        match coordinator.acquire_pending(self.id, &self.plan, &mut self.blocker, &evidence)? {
            Admission::Inspect(inspection) => {
                if available {
                    self.qualification.pending = Some(self.qualify(inspection, Arc::default())?);
                } else {
                    self.qualification.deferred = true;
                }
                Ok(false)
            }
            Admission::Granted => Ok(true),
            Admission::Waiting => Ok(false),
        }
    }

    pub(super) fn qualify_reservation(&self, inspection: Inspection) -> io::Result<Evidence> {
        let mut pending = self.qualify(inspection, self.cancel.clone())?;
        let result = pending.result.recv().map_err(|_| stopped())?;
        crate::fs::check_cancelled(&self.cancel)?;
        // Only a namespace observation can become obsolete when a competitor leaves.
        pending.evidence.observation = match result {
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted
                    || connection_failed(&error)
                    || self.leases.iter().any(|lease| lease.is_closed()) =>
            {
                return Err(error);
            }
            observation => observation,
        };
        Ok(pending.evidence)
    }

    fn qualify(&self, inspection: Inspection, cancel: Arc<AtomicBool>) -> io::Result<Pending> {
        let runtime = self.runtime.as_ref().ok_or_else(|| {
            io::Error::other("SSH connection unavailable for claim qualification")
        })?;
        let leases = self.leases.clone();
        let signal = cancel.clone();
        let (reply, result) = mpsc::sync_channel(1);
        runtime.spawn(async move {
            let _ = reply.send(inspect(inspection.scopes, &leases, &signal).await);
        });
        Ok(Pending {
            evidence: inspection.evidence,
            result,
            cancel,
        })
    }
}

fn stopped() -> io::Error {
    io::Error::other("SSH claim qualification stopped")
}

async fn inspect(
    scopes: Vec<Scope>,
    leases: &[Arc<crate::workers::Connection>],
    cancel: &AtomicBool,
) -> io::Result<Option<(u64, SftpPath)>> {
    for scope in scopes {
        crate::fs::check_cancelled(cancel)?;
        let lease = leases
            .iter()
            .find(|lease| scope.requested[0].matches_connection(lease))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Approved SSH connection closed during claim qualification",
                )
            })?;
        if let Some(owner) = namespace::conflict(lease, &scope, cancel).await? {
            return Ok(Some(owner));
        }
    }
    Ok(None)
}
