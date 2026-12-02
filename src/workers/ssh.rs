//! Connect and fetch the first directory on the existing worker runtime.
mod connection;
mod reuse;

use super::{Arc, Pool};
use crate::ssh::{
    Credentials, DISCONNECT_TIMEOUT, Session, config,
    dialog::{Auth, Challenge, Connect, Target, secret_text},
    endpoint::Endpoint,
    key_picker, trust,
};
pub(crate) use connection::Connection;
pub(super) use connection::{Retire, Retirements};
use reuse::Reuse;
use russh::keys::HashAlg;
use russh_sftp::{client::fs::ReadDir, protocol::SftpString};
use std::{io, path::PathBuf, sync::Weak};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

pub(crate) struct Connected {
    pub session: Arc<Connection>,
    pub endpoint: Endpoint,
    pub path: SftpString,
    pub rows: ReadDir,
    pub recent: crate::ssh::history::Recent,
}

type ResultSlot = Option<Result<Connected, String>>;

pub(super) struct Attempt {
    cancel: Option<oneshot::Sender<()>>,
    result: JoinHandle<ResultSlot>,
    challenge: oneshot::Receiver<Challenge>,
    approve: Option<oneshot::Sender<bool>>,
}

impl Pool {
    pub(crate) fn connect_ssh(&mut self, request: Connect) {
        self.cancel_ssh();
        let runtime = self.runtime.as_ref().expect("live runtime");
        let (cancel, cancelled) = oneshot::channel();
        let (send_challenge, challenge) = oneshot::channel();
        let (approve, approval) = oneshot::channel();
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
            request,
            cancelled,
            send_challenge,
            approval,
            candidates,
            retirement,
        ));
        self.ssh_attempt = Some(Attempt {
            cancel: Some(cancel),
            result,
            challenge,
            approve: Some(approve),
        });
    }

    pub(crate) fn ssh_challenge(&mut self) -> Option<Challenge> {
        self.ssh_attempt.as_mut()?.challenge.try_recv().ok()
    }

    pub(crate) fn approve_ssh(&mut self, remember: bool) {
        if let Some(send) = self
            .ssh_attempt
            .as_mut()
            .and_then(|attempt| attempt.approve.take())
        {
            let _ = send.send(remember);
        }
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
        self.release_ssh(pane);
        self.sftp[pane] = Some(session);
    }

    pub(crate) fn sftp_directory_check(
        &self,
        pane: usize,
    ) -> impl FnOnce(&[u8]) -> Result<(), String> + Send + use<> {
        let session = self.sftp[pane].clone();
        let handle = self
            .runtime
            .as_ref()
            .expect("live runtime")
            .handle()
            .clone();
        move |path| {
            let session = session.ok_or("SSH session is unavailable")?;
            handle
                .block_on(session.list_sftp(Some(path)))
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
    }

    pub(crate) fn release_ssh(&mut self, pane: usize) {
        self.cancel_sftp_reads(pane);
        self.sftp[pane] = None;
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
        self.cancel(pane, crate::app::RequestKind::Listing);
        self.cancel(pane, crate::app::RequestKind::Metadata);
    }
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
    challenge: oneshot::Sender<Challenge>,
    approval: oneshot::Receiver<bool>,
    candidates: Candidates,
    retirement: Retire,
) -> ResultSlot {
    let recent = request.target.recent();
    let (session, endpoint) = tokio::select! {
        biased;
        _ = &mut cancelled => return None,
        result = authenticate(request, challenge, approval, candidates, retirement) => match result {
            Ok(session) => session,
            Err(error) => return Some(Err(error)),
        },
    };
    match session.initial_sftp(cancelled).await {
        Ok((path, rows)) => Some(Ok(Connected {
            session,
            endpoint,
            path,
            rows,
            recent,
        })),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => None,
        Err(error) => Some(Err(error.to_string())),
    }
}

async fn authenticate(
    request: Connect,
    challenge: oneshot::Sender<Challenge>,
    approval: oneshot::Receiver<bool>,
    candidates: Candidates,
    retirement: Retire,
) -> Result<(Arc<Connection>, Endpoint), String> {
    let (host, home, auth) = tokio::task::spawn_blocking(move || resolve(request))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let endpoint = host.endpoint.clone();
    if let Some(session) = reuse::find(candidates, &host, &home, &auth).await {
        return Ok((session, endpoint));
    }
    let mut session = verify(&host, challenge, approval)
        .await
        .map_err(|e| e.to_string())?;
    login(&mut session, &host, &home, &auth)
        .await
        .map_err(|e| e.to_string())?;
    Ok((
        Connection::owned(session, retirement, Reuse::new(host, &auth)),
        endpoint,
    ))
}

fn resolve(request: Connect) -> io::Result<(config::Direct, PathBuf, Auth)> {
    let home = key_picker::home()?;
    let direct = match request.target {
        Target::OpenSsh(alias) => config::Config::local(&home)?.resolve(&alias, &request.auth)?,
        Target::Manual(endpoint) | Target::Managed(endpoint, _) => config::Direct {
            trust_name: trust::identity(&endpoint.host, endpoint.port),
            files: trust::Files::for_home(&home),
            endpoint,
            require_known: false,
            identities: Vec::new(),
            agent: true,
            identities_only: false,
            preferred: russh::Preferred::DEFAULT,
        },
    };
    Ok((direct, home, request.auth))
}

async fn login(
    session: &mut Session,
    host: &config::Direct,
    home: &std::path::Path,
    auth: &Auth,
) -> io::Result<()> {
    let user = &host.endpoint.user;
    let identity;
    let credentials = match auth {
        Auth::Agent => return configured_keys(session, host).await,
        Auth::Key(path, passphrase) => {
            identity = key_picker::expand(path, home);
            Credentials::PrivateKey {
                path: &identity,
                passphrase: (!passphrase.is_empty()).then(|| secret_text(passphrase)),
            }
        }
        Auth::Password(password) => Credentials::Password(secret_text(password)),
    };
    session.login(user, credentials).await
}

async fn configured_keys(session: &mut Session, host: &config::Direct) -> io::Result<()> {
    let mut last = None;
    if host.agent && host.identities_only {
        match session
            .login_configured_agent(&host.endpoint.user, &host.identities)
            .await
        {
            Ok(()) => return Ok(()),
            Err(error) => last = Some(error),
        }
    }
    for path in &host.identities {
        let result = session
            .login(
                &host.endpoint.user,
                Credentials::PrivateKey {
                    path,
                    passphrase: None,
                },
            )
            .await;
        match result {
            Ok(()) => return Ok(()),
            Err(error) => {
                last.get_or_insert(error);
            }
        }
    }
    if host.agent && !host.identities_only {
        return session.login(&host.endpoint.user, Credentials::Agent).await;
    }
    Err(last.unwrap_or_else(|| {
        io::Error::other(
            "SSH config disables the agent. Select a private key or another allowed method.",
        )
    }))
}

async fn verify(
    direct: &config::Direct,
    challenge: oneshot::Sender<Challenge>,
    approval: oneshot::Receiver<bool>,
) -> io::Result<Session> {
    let endpoint = &direct.endpoint;
    let name = &direct.trust_name;
    match trust::negotiate(direct).await? {
        trust::Verified::Known(session) => Ok(session),
        trust::Verified::FirstUse(_) if direct.require_known => Err(io::Error::other(
            "StrictHostKeyChecking requires a known SSH host key",
        )),
        trust::Verified::FirstUse(key) => {
            challenge
                .send(Challenge {
                    identity: name.to_owned(),
                    endpoint: endpoint.to_string(),
                    algorithm: key.algorithm().to_string(),
                    fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
                })
                .map_err(|_| io::Error::other("SSH connection cancelled"))?;
            let remember = approval
                .await
                .map_err(|_| io::Error::other("SSH connection cancelled"))?;
            trust::confirmed(direct, key, remember).await
        }
    }
}

pub(super) async fn execute_sftp(
    session: Option<Arc<Connection>>,
    kind: &crate::app::RequestKind,
    cancelled: oneshot::Receiver<()>,
) -> super::Value {
    use crate::app::RequestKind;
    if let RequestKind::SftpIgnore {
        path,
        entries,
        refresh,
    } = kind
    {
        let Some(session) = session else {
            return super::Value::SftpIgnored(None);
        };
        return match session
            .sftp_ignore(path, entries, *refresh, cancelled)
            .await
        {
            Ok(excluded) => super::Value::SftpIgnored(Some(excluded)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => super::Value::Cancelled,
            Err(_) => super::Value::SftpIgnored(None),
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
    use crate::fs::IgnoreContext;

    fn queue_challenge(pool: &mut Pool, name: &str) {
        let (cancel, cancelled) = oneshot::channel();
        let (offer, challenge) = oneshot::channel();
        let (approve, approval) = oneshot::channel();
        let result = pool.runtime.as_ref().unwrap().spawn(async {
            let _approval = approval;
            let _ = cancelled.await;
            None
        });
        pool.ssh_attempt = Some(Attempt {
            cancel: Some(cancel),
            result,
            challenge,
            approve: Some(approve),
        });
        assert!(
            offer
                .send(Challenge {
                    identity: name.into(),
                    endpoint: name.into(),
                    fingerprint: "fixture".into(),
                    algorithm: "ssh-ed25519".into(),
                })
                .is_ok()
        );
    }

    #[test]
    fn cancelled_attempt_cannot_supply_a_buffered_challenge_to_the_next_dialogue() {
        let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
        queue_challenge(&mut pool, "abandoned");
        pool.cancel_ssh();
        assert!(pool.ssh_challenge().is_none());
        queue_challenge(&mut pool, "current");
        assert_eq!(pool.ssh_challenge().unwrap().identity, "current");
        pool.shutdown_ssh().unwrap();
    }
}
