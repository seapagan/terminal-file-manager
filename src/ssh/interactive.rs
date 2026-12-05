//! Drive the pinned SSH client's keyboard-interactive API.
use std::{future::Future, io, time::Duration};

use russh::{
    MethodSet,
    client::{AuthResult, KeyboardInteractiveAuthResponse as Response},
};
use tokio::time::timeout;

use super::{
    Authentication, CONNECT_TIMEOUT, Session,
    dialog::{Exchange, Round, secret_text},
    rejected_credentials, timed_out,
};
use crate::ssh::config::Direct;

impl Session {
    pub(crate) async fn authentication_methods(&mut self, user: &str) -> io::Result<MethodSet> {
        let result = timeout(
            CONNECT_TIMEOUT,
            self.authentication_handle().authenticate_none(user),
        )
        .await
        .map_err(|_| timed_out("SSH authentication method discovery timed out"))?
        .map_err(io::Error::other)?;
        match result {
            AuthResult::Failure {
                remaining_methods,
                partial_success: false,
            } => Ok(remaining_methods),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SSH server did not require an initial authentication factor",
            )),
        }
    }

    pub(crate) async fn interactive(
        &mut self,
        host: &Direct,
        identity: Authentication,
        exchange: &Exchange,
    ) -> io::Result<()> {
        timeout(
            Duration::from_secs(300),
            self.interactive_rounds(host, exchange),
        )
        .await
        .map_err(|_| timed_out("SSH interactive authentication timed out"))??;
        self.finish(identity);
        Ok(())
    }

    async fn interactive_rounds(&mut self, host: &Direct, exchange: &Exchange) -> io::Result<()> {
        let mut response = receive(
            self.authentication_handle()
                .authenticate_keyboard_interactive_start(&host.endpoint.user, None),
        )
        .await?;
        let mut rounds = 0;
        loop {
            let Response::InfoRequest {
                name,
                instructions,
                prompts,
            } = response
            else {
                return match response {
                    Response::Success => Ok(()),
                    _ => Err(rejected_credentials()),
                };
            };
            if rounds == 16 {
                return Err(challenge_limit());
            }
            rounds += 1;
            let answers =
                answers(exchange, host.description(), name, instructions, prompts).await?;
            response = receive(
                self.authentication_handle()
                    .authenticate_keyboard_interactive_respond(answers),
            )
            .await?;
        }
    }
}

async fn receive(
    request: impl Future<Output = Result<Response, russh::Error>>,
) -> io::Result<Response> {
    timeout(CONNECT_TIMEOUT, request)
        .await
        .map_err(|_| timed_out("SSH interactive server response timed out"))?
        .map_err(|error| {
            io::Error::other(format!("SSH interactive authentication failed: {error}"))
        })
}

async fn answers(
    exchange: &Exchange,
    endpoint: String,
    name: String,
    instructions: String,
    prompts: Vec<russh::client::Prompt>,
) -> io::Result<Vec<String>> {
    let text = name.len()
        + instructions.len()
        + prompts
            .iter()
            .map(|prompt| prompt.prompt.len())
            .sum::<usize>();
    if prompts.len() > 8 || text > 8192 {
        return Err(challenge_limit());
    }
    if prompts.is_empty() && name.is_empty() && instructions.is_empty() {
        return Ok(Vec::new());
    }
    let answers = Round::ask(exchange, endpoint, name, instructions, prompts).await?;
    Ok(answers
        .iter()
        .map(|answer| secret_text(answer).to_owned())
        .collect())
}

fn challenge_limit() -> io::Error {
    io::Error::other("SSH interactive challenge exceeds supported limits")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn empty_challenge_needs_no_user_action() {
        let (send, mut offers) = mpsc::channel(1);
        let endpoint = "fixture@host".to_owned();
        let result = answers(&send, endpoint, String::new(), String::new(), Vec::new())
            .await
            .unwrap();
        assert!(result.is_empty());
        assert!(offers.try_recv().is_err());
    }

    #[tokio::test]
    async fn oversized_challenge_is_rejected_before_it_reaches_the_dialogue() {
        let (send, mut offers) = mpsc::channel(1);
        let endpoint = "fixture@host".to_owned();
        let prompts = || {
            (0..9)
                .map(|_| russh::client::Prompt {
                    prompt: "Prompt".into(),
                    echo: false,
                })
                .collect()
        };
        for (instructions, prompts) in [("".into(), prompts()), ("x".repeat(8193), Vec::new())] {
            let error = answers(&send, endpoint.clone(), "".into(), instructions, prompts)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("exceeds supported limits"));
            assert!(offers.try_recv().is_err());
        }
    }
}
