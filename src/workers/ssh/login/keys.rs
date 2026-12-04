use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
};

use russh::{CryptoVec, keys::Error as KeyError};

use crate::ssh::{
    Credentials, Factor, Session,
    config::{Direct, default_identities},
    dialog::{Auth, Exchange, secret_text},
    key_load_error, read_private_key,
};

use super::ask_secret;

pub(super) async fn automatic_keys(
    session: &mut Session,
    host: &Direct,
    home: &Path,
    exchange: Option<&Exchange>,
) -> io::Result<(Factor, Auth)> {
    let paths = host
        .identities
        .as_deref()
        .map_or_else(|| Cow::Owned(default_identities(home)), Cow::Borrowed);
    configured_keys(session, host, &paths, exchange).await
}

pub(super) async fn configured_keys(
    session: &mut Session,
    host: &Direct,
    paths: &[PathBuf],
    exchange: Option<&Exchange>,
) -> io::Result<(Factor, Auth)> {
    let agent_error = if host.agent && host.identities_only {
        match session
            .configured_agent_factor(&host.endpoint.user, paths)
            .await
        {
            Ok(factor) => return Ok((factor, Auth::Agent)),
            Err(error) if stop_search(session, &error) => return Err(error),
            Err(error) => Some(error),
        }
    } else {
        None
    };
    let local = file_factors(session, host, paths, exchange, agent_error).await;
    if host.agent
        && !host.identities_only
        && matches!(&local, Err(error) if !stop_search(session, error))
    {
        return session
            .first_factor(&host.endpoint.user, Credentials::Agent)
            .await
            .map(|factor| (factor, Auth::Agent));
    }
    local
}

async fn file_factors(
    session: &mut Session,
    host: &Direct,
    paths: &[PathBuf],
    exchange: Option<&Exchange>,
    mut last: Option<io::Error>,
) -> io::Result<(Factor, Auth)> {
    for path in paths {
        match file_factor(session, host, path, exchange).await {
            Ok(result) => return Ok(result),
            Err(error) if stop_search(session, &error) => return Err(error),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                last.get_or_insert(error);
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        io::Error::other(
            "SSH config disables the agent. Select a private key or another allowed method.",
        )
    }))
}

async fn file_factor(
    session: &mut Session,
    host: &Direct,
    path: &Path,
    exchange: Option<&Exchange>,
) -> io::Result<(Factor, Auth)> {
    let (key, passphrase) = match (read_private_key(path, None).await, exchange) {
        (Ok(key), _) => (key, CryptoVec::new()),
        (Err(KeyError::KeyIsEncrypted), Some(exchange)) => {
            let passphrase = ask_secret(
                host,
                exchange,
                "SSH private key passphrase",
                format!("Passphrase for {}", path.display()),
            )
            .await?;
            let key = read_private_key(path, Some(secret_text(&passphrase)))
                .await
                .map_err(|error| {
                    io::Error::new(io::ErrorKind::InvalidData, key_load_error(path, error))
                })?;
            (key, passphrase)
        }
        (Err(error), _) => return Err(key_load_error(path, error)),
    };
    let factor = session.key_factor(&host.endpoint.user, key).await?;
    Ok((factor, Auth::Key(path.to_owned(), passphrase)))
}

pub(super) fn stop_search(session: &Session, error: &io::Error) -> bool {
    session.is_closed()
        || matches!(
            error.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::Interrupted | io::ErrorKind::InvalidData
        )
}
