use std::{path::Path, sync::Arc};

use ring::{hmac, rand::SystemRandom};
use russh::keys::HashAlg;

use crate::ssh::{
    Authentication, agent_proves,
    config::Route,
    dialog::{Auth, secret_text},
    key_picker, read_private_key,
};

use super::{Candidates, Connection};

pub(super) struct Reuse {
    pub(super) route: Route,
    pub(super) jump_auth: Vec<super::recovery::Authentication>,
    pub(super) authentication: super::recovery::Authentication,
    password: Option<(hmac::Key, hmac::Tag)>,
}

impl Reuse {
    pub(super) fn new(
        route: Route,
        home: &Path,
        auth: &Auth,
        jump_auth: Vec<super::recovery::Authentication>,
    ) -> Self {
        let password = match auth {
            Auth::Password(password) => {
                hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
                    .ok()
                    .map(|key| {
                        let tag = hmac::sign(&key, password);
                        (key, tag)
                    })
            }
            _ => None,
        };
        Self {
            route,
            jump_auth,
            password,
            authentication: super::recovery::Authentication::capture(home, auth),
        }
    }

    async fn matches(&self, connection: &Connection, auth: &Auth, home: &Path) -> bool {
        match (auth, connection.authentication()) {
            (Auth::Automatic, _) | (Auth::Interactive, Authentication::Interactive) => true,
            (Auth::Password(password), Authentication::Password | Authentication::PasswordMfa) => {
                self.password
                    .as_ref()
                    .is_some_and(|(key, tag)| hmac::verify(key, password, tag.as_ref()).is_ok())
            }
            (
                Auth::Key(path, passphrase),
                Authentication::Key(expected) | Authentication::KeyMfa(expected),
            ) => {
                key_matches(
                    &key_picker::expand(path, home),
                    (!passphrase.is_empty()).then(|| secret_text(passphrase)),
                    *expected,
                )
                .await
            }
            (Auth::Agent, Authentication::Key(expected) | Authentication::KeyMfa(expected)) => {
                self.agent_matches(*expected).await
            }
            _ => false,
        }
    }

    async fn agent_matches(&self, expected: russh::keys::ssh_key::Fingerprint) -> bool {
        let host = &self.route.destination;
        for path in host.identity_files() {
            if key_matches(path, None, expected).await {
                return true;
            }
        }
        let allowed = host.identities_only.then_some(host.identity_files());
        host.agent && agent_proves(expected, allowed).await
    }
}

async fn key_matches(
    path: &Path,
    passphrase: Option<&str>,
    expected: russh::keys::ssh_key::Fingerprint,
) -> bool {
    read_private_key(path, passphrase)
        .await
        .is_ok_and(|key| key.public_key().fingerprint(HashAlg::Sha256) == expected)
}

pub(super) async fn find(
    candidates: Candidates,
    route: &Route,
    home: &Path,
    auth: &Auth,
) -> Option<Arc<Connection>> {
    let mut found: Option<Arc<Connection>> = None;
    for candidate in candidates.into_iter().flatten() {
        let Some(connection) = candidate.upgrade().filter(|session| !session.is_closed()) else {
            continue;
        };
        let Some(reuse) = connection
            .reuse
            .as_ref()
            .filter(|reuse| reuse.route.compatible(route))
        else {
            continue;
        };
        if trusts(route, &connection).await
            && reuse.matches(&connection, auth, home).await
            && !connection.is_closed()
        {
            if let Some(previous) = &found
                && !previous.is_closed()
                && !same_identity(previous, &connection)
            {
                return None;
            }
            found = Some(connection);
        }
    }
    found
}

async fn trusts(route: &Route, connection: &Connection) -> bool {
    let hosts = route.jumps.iter().chain([&route.destination]);
    let sessions = connection.jumps().iter().chain([&**connection]);
    for (host, session) in hosts.zip(sessions) {
        if !host
            .files
            .trusts(&host.trust_name, session.host_key())
            .await
        {
            return false;
        }
    }
    true
}

fn same_identity(left: &Connection, right: &Connection) -> bool {
    let route = left.jumps().iter().zip(right.jumps());
    std::iter::once((&**left, &**right)).chain(route).all(|(left, right)| {
        use Authentication::{Key, KeyMfa};
        matches!((left.authentication(), right.authentication()), (Key(a), Key(b)) | (KeyMfa(a), KeyMfa(b)) if a == b)
            && left.host_key().key_data() == right.host_key().key_data()
    })
}
