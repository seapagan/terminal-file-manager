//! Connect and fetch the first directory on the existing worker runtime.
mod connection;
mod login;
mod recovery;
mod reuse;
mod route;
pub(super) use recovery::Lost;
pub(crate) use recovery::RecoveryEvent;

use super::{Arc, Pool};
use crate::ssh::{
    DISCONNECT_TIMEOUT, Session, config,
    dialog::{Auth, Connect, Exchange, Offer, Target},
    endpoint::Endpoint,
    key_picker, trust,
};
pub(crate) use connection::Connection;
pub(super) use connection::{Retire, Retirements};
use reuse::Reuse;
use russh_sftp::{client::fs::ReadDir, protocol::SftpString};
use std::{io, path::PathBuf, sync::Weak};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

pub(crate) struct Connected {
    pub session: Arc<Connection>,
    pub endpoint: Endpoint,
    pub path: SftpString,
    pub rows: ReadDir,
    pub recent: crate::ssh::history::Recent,
}

pub(crate) enum ConnectResult {
    Opened(Connected),
    Recovered(Arc<Connection>, Arc<Connection>),
}

type ResultSlot = Option<Result<ConnectResult, String>>;

pub(super) struct Attempt {
    cancel: Option<oneshot::Sender<()>>,
    result: JoinHandle<ResultSlot>,
    offers: mpsc::Receiver<Offer>,
}

impl Pool {
    pub(crate) fn connect_ssh(&mut self, request: Connect, reconnect: Option<usize>) {
        let previous = reconnect.and_then(|pane| self.sftp[pane].clone());
        if let Some(previous) = &previous {
            self.stop_recovery(previous);
        }
        self.cancel_ssh();
        let runtime = self.runtime.as_ref().expect("live runtime");
        let (cancel, cancelled) = oneshot::channel();
        let (exchange, offers) = mpsc::channel(1);
        let [first, mut second] = self
            .sftp
            .each_ref()
            .map(|pane| pane.as_ref().map(Arc::downgrade));
        if first
            .as_ref()
            .zip(second.as_ref())
            .is_some_and(|(left, right)| left.ptr_eq(right))
        {
            second = None;
        }
        let candidates = [first, second];
        let retirement = self.retirement();
        let result = runtime.spawn(open(
            request, cancelled, exchange, candidates, retirement, previous,
        ));
        self.ssh_attempt = Some(Attempt {
            cancel: Some(cancel),
            result,
            offers,
        });
    }

    pub(crate) fn ssh_offer(&mut self) -> Option<Offer> {
        self.ssh_attempt.as_mut()?.offers.try_recv().ok()
    }

    pub(crate) fn duplicate_ssh_host(&mut self, alias: String) {
        let runtime = self.runtime.as_ref().expect("live runtime");
        self.ssh_duplicate = Some(runtime.spawn_blocking(move || {
            config::Config::local(&key_picker::home()?)?.duplicate(&alias)
        }));
    }

    pub(crate) fn ssh_duplicate(&mut self) -> Option<io::Result<config::Draft>> {
        if !self.ssh_duplicate.as_ref()?.is_finished() {
            return None;
        }
        let done = self.ssh_duplicate.take().expect("finished OpenSSH copy");
        Some(
            self.runtime
                .as_ref()
                .expect("live runtime")
                .block_on(done)
                .map_err(io::Error::other)
                .and_then(|result| result),
        )
    }

    pub(crate) fn scan_ssh_hosts(&mut self) {
        let runtime = self.runtime.as_ref().expect("live runtime");
        self.ssh_hosts =
            Some(runtime.spawn_blocking(|| config::Config::local(&key_picker::home()?)?.aliases()));
    }

    pub(crate) fn ssh_hosts(&mut self) -> Option<io::Result<Vec<String>>> {
        if !self.ssh_hosts.as_ref()?.is_finished() {
            return None;
        }
        let finished = self.ssh_hosts.take().expect("finished host scan");
        Some(
            self.runtime
                .as_ref()
                .expect("live runtime")
                .block_on(finished)
                .map_err(io::Error::other)
                .and_then(|result| result),
        )
    }

    pub(crate) fn scan_ssh_keys(&mut self) {
        self.ssh_keys = Some(
            self.runtime
                .as_ref()
                .expect("live runtime")
                .spawn_blocking(|| key_picker::scan(&key_picker::home()?.join(".ssh"))),
        );
    }

    pub(crate) fn ssh_keys(&mut self) -> Option<io::Result<Vec<PathBuf>>> {
        if !self.ssh_keys.as_ref()?.is_finished() {
            return None;
        }
        let done = self.ssh_keys.take().expect("finished key scan");
        Some(
            self.runtime
                .as_ref()
                .expect("live runtime")
                .block_on(done)
                .map_err(io::Error::other)
                .and_then(|result| result),
        )
    }

    pub(crate) fn cancel_ssh(&mut self) {
        if let Some(mut attempt) = self.ssh_attempt.take() {
            attempt.cancel.take();
            let runtime = self.runtime.as_ref().expect("live runtime");
            self.retiring_ssh
                .spawn_on(discard(attempt), runtime.handle());
        }
    }

    pub(crate) fn ssh_result(&mut self) -> ResultSlot {
        if !self.ssh_attempt.as_ref()?.result.is_finished() {
            return None;
        }
        let attempt = self.ssh_attempt.take().expect("finished SSH connection");
        let runtime = self.runtime.as_ref().expect("live runtime");
        runtime
            .block_on(attempt.result)
            .unwrap_or_else(|error| Some(Err(format!("SSH connection worker failed: {error}"))))
    }

    pub(crate) fn install_ssh(&mut self, pane: usize, session: Session) {
        self.install_connection(pane, Connection::owned(session, self.retirement(), None));
    }

    fn retirement(&self) -> Retire {
        self.retire.as_ref().expect("live SSH pool").clone()
    }

    pub(crate) fn install_connection(&mut self, pane: usize, session: Arc<Connection>) {
        self.set_ssh(pane, Some(session));
    }

    pub(crate) fn discover_ssh(&self, pane: usize) {
        if let Some(session) = &self.sftp[pane] {
            session.discover(self.runtime.as_ref().expect("live runtime").handle());
        }
    }

    pub(crate) fn ssh_capabilities(&self, pane: usize) -> crate::ssh::capabilities::Capabilities {
        self.sftp[pane]
            .as_ref()
            .map_or_else(Default::default, |session| session.capabilities())
    }

    pub(crate) fn sftp_directory_check(
        &self,
        pane: usize,
    ) -> impl FnOnce(&[u8]) -> Result<(), crate::path_copy::PreparationError> + Send + use<> {
        let session = self.sftp[pane].as_ref().map(Arc::downgrade);
        let mut changed = self.sftp_validations[pane].subscribe();
        let handle = self
            .runtime
            .as_ref()
            .expect("live runtime")
            .handle()
            .clone();
        move |path| {
            use crate::path_copy::PreparationError;
            if changed.has_changed().unwrap_or(true) {
                return Err(PreparationError::Cancelled);
            }
            let session = session
                .and_then(|session| session.upgrade())
                .filter(|session| !session.is_closed())
                .ok_or("SSH is disconnected. Use Alt+s to reconnect.")?;
            handle
                .block_on(validate_directory(&session, path, &mut changed))
                .map(|_| ())
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::Interrupted {
                        PreparationError::Cancelled
                    } else {
                        error.to_string().into()
                    }
                })
        }
    }

    pub(crate) fn cancel_sftp_validations(&self) {
        for validation in &self.sftp_validations {
            validation.send_replace(());
        }
    }

    pub(crate) fn release_ssh(&mut self, pane: usize) {
        self.set_ssh(pane, None);
    }

    fn set_ssh(&mut self, pane: usize, next: Option<Arc<Connection>>) {
        self.cancel_sftp_reads(pane);
        if let Some(old) = std::mem::replace(&mut self.sftp[pane], next)
            && !self
                .sftp
                .iter()
                .flatten()
                .any(|owner| Arc::ptr_eq(&old, owner))
        {
            old.cancel_discovery();
        }
    }

    pub(crate) fn retired_ssh(&mut self) -> Option<io::Result<()>> {
        let runtime = self.runtime.as_ref().expect("live runtime");
        while let Ok(session) = self.retirements.try_recv() {
            self.retiring_ssh
                .spawn_on(connection::retire(session), runtime.handle());
        }
        self.retiring_ssh
            .try_join_next()
            .map(|result| result.map_err(io::Error::other).and_then(|result| result))
    }

    pub(crate) fn shutdown_ssh(&mut self) -> io::Result<()> {
        self.cancel_ssh();
        self.ssh_recoveries.clear();
        for pane in 0..self.sftp.len() {
            self.release_ssh(pane);
        }
        self.retire.take();
        let runtime = self.runtime.as_ref().expect("live runtime");
        runtime.block_on(async {
            // A request may still be closing its channel after pane cancellation.
            let released = timeout(DISCONNECT_TIMEOUT, async {
                while let Some(session) = self.retirements.recv().await {
                    self.retiring_ssh.spawn(connection::retire(session));
                }
            })
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "SSH requests did not release their connections",
                )
            });
            let closed = timeout(DISCONNECT_TIMEOUT, finish_retiring(&mut self.retiring_ssh))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH disconnect timed out"))?;
            released.and(closed)
        })
    }

    fn cancel_sftp_reads(&mut self, pane: usize) {
        self.sftp_validations[pane].send_replace(());
        self.cancel(pane, crate::app::RequestKind::Listing);
        self.cancel(pane, crate::app::RequestKind::Metadata);
        // SFTP entry inspection shares the parent-identity lane.
        self.cancel(pane, crate::app::RequestKind::ParentIdentity);
    }
}

async fn validate_directory(
    session: &Session,
    path: &[u8],
    changed: &mut tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    let (cancel, cancelled) = oneshot::channel();
    let listing = session.browse_sftp(path, false, cancelled);
    tokio::pin!(listing);
    let result = tokio::select! {
        biased;
        _ = changed.changed() => {
            drop(cancel);
            listing.await
        }
        result = &mut listing => result,
    };
    result.map(|_| ())
}

async fn finish_retiring(retiring: &mut tokio::task::JoinSet<io::Result<()>>) -> io::Result<()> {
    let mut result = Ok(());
    while let Some(done) = retiring.join_next().await {
        result = result.and(done.map_err(io::Error::other).and_then(|done| done));
    }
    result
}

async fn discard(attempt: Attempt) -> io::Result<()> {
    let _ = attempt.result.await;
    Ok(())
}

type Candidates = [Option<Weak<Connection>>; super::PANE_COUNT];

async fn open(
    request: Connect,
    mut cancelled: oneshot::Receiver<()>,
    exchange: Exchange,
    candidates: Candidates,
    retirement: Retire,
    previous: Option<Arc<Connection>>,
) -> ResultSlot {
    if let Some(previous) = previous {
        return tokio::select! {
            biased;
            _ = &mut cancelled => None,
            result = recovery::reconnect(&previous, &request.auth, retirement, Some(&exchange)) => {
                Some(result.map(|next| ConnectResult::Recovered(previous, next)).map_err(|e| e.to_string()))
            }
        };
    }
    let recent = request.target.recent();
    let (session, endpoint) = tokio::select! {
        biased;
        _ = &mut cancelled => return None,
        result = authenticate(request, exchange, candidates, retirement) => match result {
            Ok(session) => session,
            Err(error) => return Some(Err(error)),
        },
    };
    match session.initial_sftp(cancelled).await {
        Ok((path, rows)) => Some(Ok(ConnectResult::Opened(Connected {
            session,
            endpoint,
            path,
            rows,
            recent,
        }))),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => None,
        Err(error) => Some(Err(error.to_string())),
    }
}

async fn authenticate(
    request: Connect,
    exchange: Exchange,
    candidates: Candidates,
    retirement: Retire,
) -> Result<(Arc<Connection>, Endpoint), String> {
    let (host, home, auth) = tokio::task::spawn_blocking(move || resolve(request))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let endpoint = host.destination.endpoint.clone();
    if let Some(session) = reuse::find(candidates, &host, &home, &auth).await {
        return Ok((session, endpoint));
    }
    let connection = route::establish(host, &home, &auth, Some(&exchange), retirement, None)
        .await
        .map_err(|e| e.to_string())?;
    Ok((connection, endpoint))
}

fn resolve(request: Connect) -> io::Result<(config::Route, PathBuf, Auth)> {
    let home = key_picker::home()?;
    let route = match request.target {
        Target::OpenSsh(alias) => {
            config::Config::local(&home)?.resolve_route(&alias, &request.auth)?
        }
        Target::Manual(endpoint) | Target::Managed(endpoint, _) => config::Route {
            jumps: Vec::new(),
            destination: config::Direct {
                jump: false,
                trust_name: trust::identity(&endpoint.host, endpoint.port),
                files: trust::Files::for_home(&home),
                endpoint,
                require_known: false,
                identities: None,
                agent: true,
                identities_only: false,
                auth_policy: config::AuthPolicy::default(),
                preferred: russh::Preferred::DEFAULT,
            },
        },
    };
    Ok((route, home, request.auth))
}

pub(super) async fn execute_sftp(
    session: Option<Arc<Connection>>,
    kind: &crate::app::RequestKind,
    cancelled: oneshot::Receiver<()>,
) -> super::Value {
    use crate::app::RequestKind;
    if let RequestKind::SftpMetadata(path) = kind {
        return inspect_sftp(session, path, cancelled).await;
    }
    if let RequestKind::SftpIgnore {
        path,
        entries,
        refresh,
    } = kind
    {
        let Some(session) = session else {
            return super::Value::Failed("SSH session is unavailable".into());
        };
        return match session
            .sftp_ignore(path, entries, *refresh, cancelled)
            .await
        {
            Ok(excluded) => super::Value::SftpIgnored(excluded),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => super::Value::Cancelled,
            Err(error) => super::Value::Failed(error.to_string()),
        };
    }
    let activate = matches!(kind, RequestKind::SftpActivate(_));
    read_sftp(
        session,
        kind.sftp_path().expect("SFTP listing"),
        activate,
        cancelled,
    )
    .await
}

async fn inspect_sftp(
    session: Option<Arc<Connection>>,
    path: &SftpString,
    cancelled: oneshot::Receiver<()>,
) -> super::Value {
    let Some(session) = session else {
        return super::Value::SftpMetadata(Err("SSH session is unavailable".into()));
    };
    match session.inspect_sftp(path.as_bytes(), Some(cancelled)).await {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => super::Value::Cancelled,
        result => super::Value::SftpMetadata(result.map_err(|error| error.to_string())),
    }
}

async fn read_sftp(
    session: Option<Arc<Connection>>,
    path: &russh_sftp::protocol::SftpString,
    activate: bool,
    cancelled: oneshot::Receiver<()>,
) -> super::Value {
    let Some(session) = session else {
        return super::Value::SftpListing(Err("SSH session is unavailable".into()));
    };
    let listing = session
        .browse_sftp(path.as_bytes(), activate, cancelled)
        .await;
    drop(session);
    match listing {
        Ok(Some(entries)) => super::Value::SftpListing(Ok(crate::app::remote_entries(entries))),
        Ok(None) => super::Value::SftpFile,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => super::Value::Cancelled,
        Err(error) => super::Value::SftpListing(Err(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fs::IgnoreContext, ssh::dialog::Challenge};

    fn queue_challenge(pool: &mut Pool, name: &str) {
        let (cancel, cancelled) = oneshot::channel();
        let (offer, offers) = mpsc::channel(1);
        let (approve, approval) = oneshot::channel();
        let result = pool.runtime.as_ref().unwrap().spawn(async {
            let _approval = approval;
            let _ = cancelled.await;
            None
        });
        pool.ssh_attempt = Some(Attempt {
            cancel: Some(cancel),
            result,
            offers,
        });
        assert!(
            offer
                .try_send(Offer::Trust(
                    Challenge {
                        identity: name.into(),
                        endpoint: name.into(),
                        fingerprint: "fixture".into(),
                        algorithm: "ssh-ed25519".into(),
                    },
                    approve
                ))
                .is_ok()
        );
    }

    #[test]
    fn cancelled_attempt_cannot_supply_a_buffered_challenge_to_the_next_dialogue() {
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        queue_challenge(&mut pool, "abandoned");
        pool.cancel_ssh();
        assert!(pool.ssh_offer().is_none());
        queue_challenge(&mut pool, "current");
        assert!(
            matches!(pool.ssh_offer(), Some(Offer::Trust(challenge, _)) if challenge.identity == "current")
        );
        pool.shutdown_ssh().unwrap();
    }
}
