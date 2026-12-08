//! Establish or recover a complete route with independently trusted transports.
use super::{
    Connection, Retire, Reuse,
    login::{login, resume_jump},
    recovery::Authentication,
};
use crate::ssh::{
    Session,
    config::{Direct, Route},
    dialog::{Auth, Challenge, Exchange, Offer, wait},
    trust,
};
use russh::keys::{HashAlg, PublicKey};
use std::{io, path::Path, sync::Arc};
use tokio::sync::oneshot;

pub(super) async fn establish(
    route: Route,
    home: &Path,
    auth: &Auth,
    exchange: Option<&Exchange>,
    retirement: Retire,
    previous: Option<&Connection>,
) -> io::Result<Arc<Connection>> {
    let mut pending = Pending {
        sessions: Vec::new(),
        retirement,
    };
    let mut recipes = Vec::with_capacity(route.jumps.len());
    for (index, hop) in route.jumps.iter().enumerate() {
        let recipe =
            previous.map(|old| &old.reuse.as_ref().expect("recovery route").jump_auth[index]);
        let expected = previous.map(|old| &old.jumps()[index]);
        let effective = pending
            .login(hop, home, &Auth::Automatic, exchange, expected, recipe)
            .await?;
        recipes.push(recipe.cloned().unwrap_or_else(|| {
            Authentication::capture(home, &effective.expect("automatic jump authentication"))
        }));
    }
    let destination = &route.destination;
    let effective = pending
        .login(
            destination,
            home,
            auth,
            exchange,
            previous.map(|old| &**old),
            None,
        )
        .await?;
    let reuse = Reuse::new(route, home, effective.as_ref().unwrap_or(auth), recipes);
    Ok(Connection::owned(
        pending.take(),
        pending.retirement.clone(),
        Some(reuse),
    ))
}

struct Pending {
    sessions: Vec<Session>,
    retirement: Retire,
}

impl Pending {
    fn take(&mut self) -> Session {
        let destination = self.sessions.pop().expect("established SSH route");
        destination.with_jumps(std::mem::take(&mut self.sessions))
    }

    async fn login(
        &mut self,
        host: &Direct,
        home: &Path,
        auth: &Auth,
        exchange: Option<&Exchange>,
        expected: Option<&Session>,
        recipe: Option<&Authentication>,
    ) -> io::Result<Option<Auth>> {
        let session = verify(
            host,
            self.sessions.last(),
            exchange,
            expected.map(Session::host_key),
        )
        .await
        .map_err(|e| at(host, e))?;
        self.sessions.push(session);
        let session = self.sessions.last_mut().expect("verified SSH host");
        let effective = if let Some(recipe) = recipe {
            let old = expected.expect("previous jump authentication");
            resume_jump(session, host, recipe, old.authentication(), exchange, home)
                .await
                .map(|()| None)
        } else {
            login(
                session,
                host,
                home,
                auth,
                exchange,
                expected.map(Session::authentication),
            )
            .await
        };
        let effective =
            effective.map_err(|e| at(host, login_error(session, e, expected.is_some())))?;
        if expected.is_some_and(|old| old.authentication() != session.authentication()) {
            return Err(at(
                host,
                denied("SSH authentication identity changed since the pane was connected"),
            ));
        }
        Ok(effective)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.sessions.is_empty() {
            // Retire a cancelled or failed route in the same order as a pooled route.
            let session = self.take();
            let _ = self.retirement.send(session);
        }
    }
}

fn at(host: &Direct, error: io::Error) -> io::Error {
    if host.jump {
        io::Error::new(error.kind(), format!("{}: {error}", host.description()))
    } else {
        error
    }
}

fn login_error(session: &Session, error: io::Error, reconnecting: bool) -> io::Error {
    if !reconnecting || session.is_closed() || error.kind() == io::ErrorKind::TimedOut {
        return error;
    }
    denied(format!("SSH reconnect authentication failed: {error}"))
}

async fn verify(
    host: &Direct,
    via: Option<&Session>,
    exchange: Option<&Exchange>,
    expected: Option<&PublicKey>,
) -> io::Result<Session> {
    match trust::negotiate(host, via).await? {
        trust::Verified::Known(session) if key_matches(expected, session.host_key()) => {
            Ok(*session)
        }
        trust::Verified::FirstUse(key) if key_matches(expected, &key) => {
            confirm_trust(host, via, key, exchange).await
        }
        _ => Err(denied("SSH host key changed since the pane was connected")),
    }
}

fn key_matches(expected: Option<&PublicKey>, presented: &PublicKey) -> bool {
    expected.is_none_or(|key| key.key_data() == presented.key_data())
}

async fn confirm_trust(
    host: &Direct,
    via: Option<&Session>,
    key: PublicKey,
    exchange: Option<&Exchange>,
) -> io::Result<Session> {
    if host.require_known {
        return Err(denied(
            "StrictHostKeyChecking requires a known SSH host key",
        ));
    }
    let exchange = exchange
        .ok_or_else(|| denied("SSH host trust requires confirmation. Use Alt+s to reconnect."))?;
    let (reply, response) = oneshot::channel();
    exchange
        .send(Offer::Trust(
            Challenge {
                identity: host.trust_name.clone(),
                endpoint: host.description(),
                algorithm: key.algorithm().to_string(),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            },
            reply,
        ))
        .await
        .map_err(|_| io::Error::other("SSH connection cancelled"))?;
    let remember = wait(response).await?;
    trust::confirmed(host, key, remember, via).await
}

fn denied(error: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, error.into())
}
