//! Recover installed transports without changing their pane ownership.
#[cfg(test)]
mod tests;

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

use crate::ssh::{
    dialog::{Auth, Dialog, Exchange, Field, Method},
    key_picker, trust,
};
use tokio::{
    task::JoinHandle,
    time::{sleep, timeout},
};

use super::{Connection, Pool, Retire, Reuse, confirm_trust, login};

type Attempt = JoinHandle<io::Result<Arc<Connection>>>;

pub(in crate::workers) struct Lost {
    connection: Weak<Connection>,
    attempt: Option<Attempt>,
}

impl Drop for Lost {
    fn drop(&mut self) {
        if let Some(attempt) = self.attempt.take() {
            attempt.abort();
        }
    }
}

pub(crate) enum RecoveryEvent {
    Lost(Vec<usize>, bool),
    Restored(Vec<usize>),
    Stopped(Vec<usize>, String),
}

pub(super) enum Authentication {
    Agent,
    Key(PathBuf, bool),
    Password,
    Interactive,
}

impl Authentication {
    pub(super) fn capture(home: &Path, auth: &Auth) -> Self {
        match auth {
            Auth::Agent => Self::Agent,
            Auth::Key(path, secret) => {
                Self::Key(key_picker::expand(path, home), !secret.is_empty())
            }
            Auth::Password(_) => Self::Password,
            Auth::Interactive => Self::Interactive,
            Auth::Automatic => unreachable!("automatic authentication resolves a recovery recipe"),
        }
    }

    fn unattended(&self) -> Option<Auth> {
        match self {
            Self::Agent => Some(Auth::Agent),
            Self::Key(path, false) => Some(Auth::Key(path.clone(), Default::default())),
            _ => None,
        }
    }

    fn prefill(&self, dialog: &mut Dialog) {
        dialog.method = match self {
            Self::Agent => Method::Agent,
            Self::Key(path, _) => {
                dialog.reconnect_key = Some(path.clone());
                Method::Key
            }
            Self::Password => Method::Password,
            Self::Interactive => Method::Interactive,
        };
        dialog.focus = match self {
            Self::Agent | Self::Key(_, false) | Self::Interactive => Field::Button(0),
            _ => Field::Secret,
        };
    }
}

impl Pool {
    fn owners(&self, connection: &Arc<Connection>) -> Vec<usize> {
        self.sftp
            .iter()
            .enumerate()
            .filter_map(|(pane, current)| {
                current
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, connection))
                    .then_some(pane)
            })
            .collect()
    }

    pub(crate) fn collect_recovery(&mut self) -> Vec<RecoveryEvent> {
        let mut events = Vec::new();
        let mut tracked = std::mem::take(&mut self.ssh_recoveries);
        tracked.retain_mut(|lost| self.collect_lost(lost, &mut events));
        for pane in self
            .sftp
            .clone()
            .into_iter()
            .flatten()
            .filter(|session| session.is_closed())
        {
            let pointer = Arc::downgrade(&pane);
            if tracked.iter().any(|lost| lost.connection.ptr_eq(&pointer)) {
                continue;
            }
            let owners = self.owners(&pane);
            for &id in &owners {
                self.cancel_sftp_reads(id);
            }
            let attempt = self.start_recovery(pane);
            events.push(RecoveryEvent::Lost(owners, attempt.is_some()));
            tracked.push(Lost {
                connection: pointer,
                attempt,
            });
        }
        self.ssh_recoveries = tracked;
        events
    }

    fn collect_lost(&mut self, lost: &mut Lost, events: &mut Vec<RecoveryEvent>) -> bool {
        let Some(old) = lost.connection.upgrade() else {
            return false;
        };
        let owners = self.owners(&old);
        if owners.is_empty() {
            return false;
        }
        if lost.attempt.as_ref().is_some_and(Attempt::is_finished) {
            let task = lost.attempt.take().expect("finished SSH recovery");
            match self.runtime.as_ref().expect("live runtime").block_on(task) {
                Ok(Ok(next)) => {
                    events.push(RecoveryEvent::Restored(self.restore_connection(&old, next)))
                }
                Ok(Err(error)) => events.push(RecoveryEvent::Stopped(owners, error.to_string())),
                Err(error) => events.push(RecoveryEvent::Stopped(owners, error.to_string())),
            }
        }
        true
    }

    fn start_recovery(&self, old: Arc<Connection>) -> Option<Attempt> {
        let auth = old.reuse.as_ref()?.authentication.unattended()?;
        if matches!(
            old.authentication(),
            crate::ssh::Authentication::Interactive
                | crate::ssh::Authentication::KeyMfa(_)
                | crate::ssh::Authentication::PasswordMfa
        ) {
            return None;
        }
        let retirement = self.retirement();
        let runtime = self.runtime.as_ref().expect("live runtime");
        Some(runtime.spawn(retry(old, auth, retirement)))
    }

    pub(crate) fn restore_connection(
        &mut self,
        old: &Arc<Connection>,
        next: Arc<Connection>,
    ) -> Vec<usize> {
        let owners = self.owners(old);
        for &pane in &owners {
            self.install_connection(pane, next.clone());
        }
        owners
    }

    fn recovery_for(&mut self, connection: &Arc<Connection>) -> Option<&mut Lost> {
        let pointer = Arc::downgrade(connection);
        self.ssh_recoveries
            .iter_mut()
            .find(|lost| lost.connection.ptr_eq(&pointer))
    }

    pub(super) fn stop_recovery(&mut self, connection: &Arc<Connection>) {
        if let Some(attempt) = self
            .recovery_for(connection)
            .and_then(|lost| lost.attempt.take())
        {
            attempt.abort();
        }
    }

    pub(crate) fn cancel_recovery(&mut self, pane: usize) -> Vec<usize> {
        let Some(connection) = self.sftp[pane].clone() else {
            return Vec::new();
        };
        let attempt = self
            .recovery_for(&connection)
            .and_then(|lost| lost.attempt.take_if(|attempt| !attempt.is_finished()));
        let Some(attempt) = attempt else {
            return Vec::new();
        };
        attempt.abort();
        self.owners(&connection)
    }

    pub(crate) fn prepare_reconnect(&mut self, dialog: &mut Dialog) -> bool {
        let Some(recipe) = self.sftp[dialog.pane]
            .as_ref()
            .filter(|session| session.is_closed())
            .and_then(|session| session.reuse.as_ref())
        else {
            return false;
        };
        dialog.endpoint = recipe.host.endpoint.to_string();
        dialog.session_menu = false;
        dialog.reconnect = true;
        recipe.authentication.prefill(dialog);
        true
    }
}

async fn retry(
    old: Arc<Connection>,
    auth: Auth,
    retirement: Retire,
) -> io::Result<Arc<Connection>> {
    let mut last = None;
    for delay in [1, 2, 4] {
        sleep(Duration::from_secs(delay)).await;
        match timeout(
            Duration::from_secs(12),
            reconnect(&old, &auth, retirement.clone(), None),
        )
        .await
        {
            Ok(Ok(session)) => return Ok(session),
            Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
            Ok(Err(error)) => last = Some(error),
            Err(_) => {
                last = Some(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "SSH reconnect timed out",
                ))
            }
        }
    }
    Err(io::Error::other(format!(
        "SSH reconnection attempts exhausted: {}",
        last.expect("reconnect attempted")
    )))
}

pub(super) async fn reconnect(
    old: &Connection,
    auth: &Auth,
    retirement: Retire,
    manual: Option<&Exchange>,
) -> io::Result<Arc<Connection>> {
    let host = &old
        .reuse
        .as_ref()
        .ok_or_else(|| io::Error::other("Reconnect using the SSH host form"))?
        .host;
    let mut session = trusted_session(host, old.host_key(), manual).await?;
    login(&mut session, host, Path::new(""), auth, manual)
        .await
        .map_err(|error| reconnect_login_error(&session, error))?;
    if session.authentication() != old.authentication() {
        return Err(denied(
            "SSH authentication identity changed since the pane was connected",
        ));
    }
    Ok(Connection::owned(
        session,
        retirement,
        Some(Reuse::new(host.clone(), Path::new(""), auth)),
    ))
}

fn reconnect_login_error(session: &crate::ssh::Session, error: io::Error) -> io::Error {
    if session.is_closed() || error.kind() == io::ErrorKind::TimedOut {
        return error;
    }
    denied(format!("SSH reconnect authentication failed: {error}"))
}

async fn trusted_session(
    host: &crate::ssh::config::Direct,
    expected: &russh::keys::PublicKey,
    manual: Option<&Exchange>,
) -> io::Result<crate::ssh::Session> {
    match trust::negotiate(host).await? {
        trust::Verified::Known(session) if session.host_key().key_data() == expected.key_data() => {
            Ok(session)
        }
        trust::Verified::FirstUse(key) if key.key_data() == expected.key_data() => {
            let exchange = manual.ok_or_else(|| {
                denied("SSH host trust requires confirmation. Use Alt+s to reconnect.")
            })?;
            confirm_trust(host, key, exchange).await
        }
        _ => Err(denied("SSH host key changed since the pane was connected")),
    }
}

fn denied(error: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, error.into())
}
