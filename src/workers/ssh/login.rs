mod keys;
use super::recovery::Authentication as Recipe;
use keys::{automatic_keys, configured_keys, file_factor, stop_search};

use crate::ssh::{
    Authentication, Credentials, Factor, Session, config,
    dialog::{Auth, Exchange, Method, Round, secret_text},
    key_picker,
};
use russh::{MethodKind, MethodSet, client::Prompt, keys::ssh_key::Fingerprint};
use std::{io, path::Path};

pub(super) async fn login(
    session: &mut Session,
    host: &config::Direct,
    home: &Path,
    auth: &Auth,
    exchange: Option<&Exchange>,
    expected: Option<&Authentication>,
) -> io::Result<Option<Auth>> {
    if matches!(auth, Auth::Automatic) {
        return automatic(session, host, home, exchange).await.map(Some);
    }
    if matches!(auth, Auth::Agent) {
        let (factor, _) = configured_keys(
            session,
            host,
            host.identity_files(),
            None,
            false,
            expected.map(original_key),
        )
        .await?;
        finish_factor(session, host, factor, exchange).await?;
    } else {
        selected(session, host, home, auth, exchange, expected).await?;
    }
    Ok(None)
}

pub(super) async fn resume_jump(
    session: &mut Session,
    host: &config::Direct,
    recipe: &Recipe,
    identity: &Authentication,
    exchange: Option<&Exchange>,
) -> io::Result<()> {
    let factor = match recipe {
        Recipe::Password => {
            let auth = password(host, prompts(exchange)?).await?;
            return selected(session, host, Path::new(""), &auth, exchange, None).await;
        }
        Recipe::Interactive => {
            return selected(
                session,
                host,
                Path::new(""),
                &Auth::Interactive,
                exchange,
                None,
            )
            .await;
        }
        Recipe::Key(path, _) => {
            file_factor(session, host, path, exchange, Some(original_key(identity)))
                .await?
                .0
        }
        Recipe::Agent => {
            let allowed = host.identities_only.then_some(host.identity_files());
            session
                .agent_factor(&host.endpoint.user, allowed, Some(original_key(identity)))
                .await?
        }
    };
    finish_factor(session, host, factor, exchange).await
}

fn original_key(identity: &Authentication) -> Fingerprint {
    match identity {
        Authentication::Key(key) | Authentication::KeyMfa(key) => *key,
        _ => unreachable!("SSH key recovery recipe requires a key identity"),
    }
}

async fn automatic(
    session: &mut Session,
    host: &config::Direct,
    home: &Path,
    exchange: Option<&Exchange>,
) -> io::Result<Auth> {
    let methods = session.authentication_methods(&host.endpoint.user).await?;
    let mut available = host
        .auth_policy
        .0
        .iter()
        .copied()
        .filter(|method| offered(*method, &methods));
    let first = available
        .next()
        .ok_or_else(|| denied("SSH server offers no permitted authentication method"))?;
    if first == Method::Key {
        return key_or_prompt(session, host, home, exchange, available.next()).await;
    }
    prompted(session, host, home, first, exchange).await
}

async fn key_or_prompt(
    session: &mut Session,
    host: &config::Direct,
    home: &Path,
    exchange: Option<&Exchange>,
    fallback: Option<Method>,
) -> io::Result<Auth> {
    let failure = match automatic_keys(session, host, home, exchange).await {
        Ok((factor, auth)) => {
            finish_factor(session, host, factor, exchange).await?;
            return Ok(auth);
        }
        Err(error) => error,
    };
    if let Some(method) = fallback
        && !stop_search(session, &failure)
    {
        return prompted(session, host, home, method, exchange).await;
    }
    Err(failure)
}

fn offered(method: Method, advertised: &MethodSet) -> bool {
    let method = match method {
        Method::Key => MethodKind::PublicKey,
        Method::Interactive => MethodKind::KeyboardInteractive,
        Method::Password => MethodKind::Password,
        _ => return false,
    };
    advertised.contains(&method)
}

async fn prompted(
    session: &mut Session,
    host: &config::Direct,
    home: &Path,
    method: Method,
    exchange: Option<&Exchange>,
) -> io::Result<Auth> {
    let auth = match method {
        Method::Interactive => Auth::Interactive,
        Method::Password => password(host, prompts(exchange)?).await?,
        _ => unreachable!("offered method requiring a prompt"),
    };
    selected(session, host, home, &auth, exchange, None).await?;
    Ok(auth)
}

async fn password(host: &config::Direct, exchange: &Exchange) -> io::Result<Auth> {
    ask_secret(
        host,
        exchange,
        "SSH password authentication",
        "Password".into(),
    )
    .await
    .map(Auth::Password)
}

async fn ask_secret(
    host: &config::Direct,
    exchange: &Exchange,
    name: &str,
    prompt: String,
) -> io::Result<russh::CryptoVec> {
    let mut answers = Round::ask(
        exchange,
        host.description(),
        name.into(),
        String::new(),
        vec![Prompt {
            prompt,
            echo: false,
        }],
    )
    .await?;
    Ok(answers.pop().expect("one secret prompt"))
}

async fn selected(
    session: &mut Session,
    host: &config::Direct,
    home: &Path,
    auth: &Auth,
    exchange: Option<&Exchange>,
    expected: Option<&Authentication>,
) -> io::Result<()> {
    if matches!(auth, Auth::Interactive) {
        return session
            .interactive(host, Authentication::Interactive, prompts(exchange)?)
            .await;
    }
    let factor = first_factor(session, host, home, auth, expected).await?;
    finish_factor(session, host, factor, exchange).await
}

async fn finish_factor(
    session: &mut Session,
    host: &config::Direct,
    factor: Factor,
    exchange: Option<&Exchange>,
) -> io::Result<()> {
    if let Some(identity) = factor.interactive_identity() {
        if !host.auth_policy.permits(Method::Interactive) {
            return Err(denied(
                "SSH requires keyboard-interactive authentication, which is disabled by this OpenSSH configuration",
            ));
        }
        return session
            .interactive(host, identity, prompts(exchange)?)
            .await;
    }
    session.finish(factor.complete()?);
    Ok(())
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn prompts(exchange: Option<&Exchange>) -> io::Result<&Exchange> {
    exchange.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH requires a fresh interactive response. Use Alt+s to reconnect.",
        )
    })
}

async fn first_factor(
    session: &mut Session,
    host: &config::Direct,
    home: &std::path::Path,
    auth: &Auth,
    expected: Option<&Authentication>,
) -> io::Result<Factor> {
    let user = &host.endpoint.user;
    let identity;
    let (credentials, expected_key) = match auth {
        Auth::Key(path, passphrase) => {
            identity = key_picker::expand(path, home);
            (
                Credentials::PrivateKey {
                    path: &identity,
                    passphrase: (!passphrase.is_empty()).then(|| secret_text(passphrase)),
                },
                expected.map(original_key),
            )
        }
        Auth::Password(password) => (Credentials::Password(secret_text(password)), None),
        Auth::Agent | Auth::Interactive | Auth::Automatic => {
            unreachable!("first-factor credential")
        }
    };
    session.first_factor(user, credentials, expected_key).await
}
