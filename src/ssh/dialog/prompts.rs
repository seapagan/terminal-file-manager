//! One reply capability per displayed question, owned by that connection attempt.
use std::{io, time::Duration};

use russh::{CryptoVec, client::Prompt};
use tokio::sync::{mpsc, oneshot};

use super::{Challenge, Dialog, Field, secret_text};

pub(crate) type Exchange = mpsc::Sender<Offer>;

pub(crate) enum Offer {
    Trust(Challenge, oneshot::Sender<bool>),
    Interactive(Round),
}

pub(crate) struct Round {
    pub endpoint: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<Prompt>,
    pub answers: Vec<CryptoVec>,
    pub scroll: Option<usize>,
    reply: oneshot::Sender<Vec<CryptoVec>>,
}

impl Round {
    pub(crate) async fn ask(
        exchange: &Exchange,
        endpoint: String,
        name: String,
        instructions: String,
        prompts: Vec<Prompt>,
    ) -> io::Result<Vec<CryptoVec>> {
        let (reply, response) = oneshot::channel();
        let answers = (0..prompts.len()).map(|_| CryptoVec::new()).collect();
        let round = Self {
            endpoint,
            name,
            instructions,
            prompts,
            answers,
            scroll: None,
            reply,
        };
        exchange
            .send(Offer::Interactive(round))
            .await
            .map_err(|_| cancelled())?;
        wait(response).await
    }

    pub(crate) fn submit(self) {
        let _ = self.reply.send(self.answers);
    }
}

pub(crate) async fn wait<T>(response: oneshot::Receiver<T>) -> io::Result<T> {
    tokio::time::timeout(Duration::from_secs(120), response)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH confirmation timed out"))?
        .map_err(|_| cancelled())
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "SSH connection cancelled")
}

impl Dialog {
    pub(crate) fn show_offer(&mut self, offer: Offer) {
        self.input_stage = Default::default();
        match offer {
            Offer::Trust(challenge, reply) => {
                self.trust = Some(challenge);
                self.confirm = Some(reply);
                self.choice = 2;
            }
            Offer::Interactive(round) => {
                self.focus = if round.prompts.is_empty() {
                    Field::Button(0)
                } else {
                    Field::Answer(0)
                };
                self.round = Some(round);
            }
        }
    }

    fn focused_secret(&mut self) -> Option<&mut CryptoVec> {
        match self.focus {
            Field::Answer(index) => self.round.as_mut()?.answers.get_mut(index),
            _ => Some(&mut self.secret),
        }
    }

    pub fn append_secret(&mut self, text: &str, limit: usize) {
        if let Some(secret) = self.focused_secret()
            && secret.len() + text.len() <= limit
        {
            secret.extend(text.as_bytes());
        }
    }

    pub fn erase_secret(&mut self) {
        if let Some(secret) = self.focused_secret() {
            let width = secret_text(secret)
                .chars()
                .next_back()
                .map_or(0, char::len_utf8);
            secret.resize(secret.len() - width);
        }
    }
}
