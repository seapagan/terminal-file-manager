use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
};

use russh::{
    CryptoVec,
    keys::{Error as KeyError, HashAlg, ssh_key::Fingerprint},
};

use crate::ssh::{
    Factor, Session,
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
    configured_keys(session, host, &paths, exchange, true, None).await
}

pub(super) async fn configured_keys(
    session: &mut Session,
    host: &Direct,
    paths: &[PathBuf],
    exchange: Option<&Exchange>,
    prefer_agent: bool,
    expected: Option<Fingerprint>,
) -> io::Result<(Factor, Auth)> {
    if !host.agent {
        return file_factors(session, host, paths, exchange, expected, None).await;
    }
    if prefer_agent || host.identities_only {
        return agent_then_files(session, host, paths, exchange, expected).await;
    }
    match file_factors(session, host, paths, exchange, expected, None).await {
        Err(error) if !stop_search(session, &error) => session
            .agent_factor(&host.endpoint.user, None, expected)
            .await
            .map(|factor| (factor, Auth::Agent)),
        result => result,
    }
}

async fn agent_then_files(
    session: &mut Session,
    host: &Direct,
    paths: &[PathBuf],
    exchange: Option<&Exchange>,
    expected: Option<Fingerprint>,
) -> io::Result<(Factor, Auth)> {
    let allowed = host.identities_only.then_some(paths);
    let factor = session
        .agent_factor(&host.endpoint.user, allowed, expected)
        .await;
    match factor {
        Ok(factor) => Ok((factor, Auth::Agent)),
        Err(error) if stop_search(session, &error) => Err(error),
        Err(error) => file_factors(session, host, paths, exchange, expected, Some(error)).await,
    }
}

async fn file_factors(
    session: &mut Session,
    host: &Direct,
    paths: &[PathBuf],
    exchange: Option<&Exchange>,
    expected: Option<Fingerprint>,
    mut last: Option<io::Error>,
) -> io::Result<(Factor, Auth)> {
    for path in paths {
        match file_factor(session, host, path, exchange, expected).await {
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

pub(super) async fn file_factor(
    session: &mut Session,
    host: &Direct,
    path: &Path,
    exchange: Option<&Exchange>,
    expected: Option<Fingerprint>,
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
    if expected.is_some_and(|expected| key.public_key().fingerprint(HashAlg::Sha256) != expected) {
        return Err(super::denied(
            "SSH private key changed since the pane was connected",
        ));
    }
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
