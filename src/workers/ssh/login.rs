use crate::ssh::{
    Credentials, Session, config,
    dialog::{Auth, secret_text},
    key_picker,
};
use std::io;

pub(super) async fn login(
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
