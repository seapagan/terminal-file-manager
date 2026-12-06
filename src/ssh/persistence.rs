//! Ordered SSH history and managed-host persistence on the bounded file worker.
use super::{dialog::HostChange, files, history, profiles};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::{runtime::Runtime, sync::mpsc, task::JoinHandle, time::timeout};

const QUEUE: usize = 16;

pub(crate) enum Command {
    Load,
    Recent(history::Recent),
    Edit(Box<HostChange>, Arc<()>),
}

impl Command {
    pub(crate) fn edit(&self) -> Option<Arc<()>> {
        match self {
            Self::Edit(_, receipt) => Some(Arc::clone(receipt)),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Update {
    pub history: Option<history::History>,
    pub profiles: Option<Vec<profiles::Profile>>,
    pub errors: Vec<String>,
}

pub(crate) struct Completion {
    pub edit: Option<Arc<()>>,
    pub update: Update,
    pub write: bool,
}

pub(crate) struct Worker {
    requests: Option<mpsc::Sender<Command>>,
    results: mpsc::Receiver<Completion>,
    task: JoinHandle<()>,
    pending_writes: usize,
}

impl Worker {
    pub(crate) fn new(runtime: &Runtime, config: Option<PathBuf>) -> Self {
        let store = Store::new(config);
        Self::with_store(runtime, move |command| store.execute(command))
    }

    pub(crate) fn with_store(
        runtime: &Runtime,
        execute: impl Fn(Command) -> Update + Send + Sync + 'static,
    ) -> Self {
        let (requests, pending) = mpsc::channel(QUEUE);
        let (finished, results) = mpsc::channel(QUEUE);
        let task = runtime.spawn(serve(pending, finished, Arc::new(execute)));
        Self {
            requests: Some(requests),
            results,
            task,
            pending_writes: 0,
        }
    }

    pub(crate) fn submit(&mut self, request: Command) -> Result<(), Command> {
        let write = !matches!(request, Command::Load);
        self.requests
            .as_ref()
            .expect("live SSH storage worker")
            .try_send(request)
            .map_err(mpsc::error::TrySendError::into_inner)?;
        self.pending_writes += usize::from(write);
        Ok(())
    }

    pub(crate) fn next(&mut self) -> Option<Completion> {
        let result = self.results.try_recv().ok()?;
        self.pending_writes -= usize::from(result.write);
        Some(result)
    }

    pub(crate) fn shutdown(mut self, runtime: &Runtime, budget: Duration) -> io::Result<()> {
        if self.pending_writes == 0 {
            return Ok(());
        }
        self.requests.take();
        let mut errors = Vec::new();
        if runtime
            .block_on(async { timeout(budget, self.drain(&mut errors)).await })
            .is_err()
        {
            errors.push(
                "Timed out waiting for SSH storage. An in-progress write may have completed. Check the saved hosts and history before retrying.".into(),
            );
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(errors.join("\n")))
        }
    }

    async fn drain(&mut self, errors: &mut Vec<String>) {
        while let Some(result) = self.results.recv().await {
            if result.write {
                errors.extend(result.update.errors);
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Stops pending work. A file operation already on a blocking thread
        // can still finish, so shutdown reports an uncertain result.
        self.task.abort();
    }
}

async fn serve(
    mut pending: mpsc::Receiver<Command>,
    finished: mpsc::Sender<Completion>,
    execute: Arc<impl Fn(Command) -> Update + Send + Sync + 'static>,
) {
    while let Some(command) = pending.recv().await {
        let edit = command.edit();
        let write = !matches!(command, Command::Load);
        let execute = Arc::clone(&execute);
        let update = files::ordered(move || execute(command))
            .await
            .unwrap_or_else(|error| Update {
                errors: vec![error.to_string()],
                ..Update::default()
            });
        if finished
            .send(Completion {
                edit,
                update,
                write,
            })
            .await
            .is_err()
        {
            break;
        }
    }
}

struct Store {
    history: Option<PathBuf>,
    profiles: Option<PathBuf>,
}

impl Store {
    fn new(config: Option<PathBuf>) -> Self {
        Self {
            history: config
                .as_ref()
                .map(|path| path.with_file_name("ssh-history")),
            profiles: config.map(|path| path.with_file_name("ssh-hosts.toml")),
        }
    }

    fn execute(&self, command: Command) -> Update {
        let mut update = Update::default();
        match command {
            Command::Load => self.load(&mut update),
            Command::Recent(recent) => match self.change_history(history::Change::Use(recent)) {
                Ok(history) => update.history = Some(history),
                Err(error) => update
                    .errors
                    .push(format!("Could not save recent SSH hosts: {error}")),
            },
            Command::Edit(change, _) => {
                if let Err(error) = self.edit(*change, &mut update) {
                    update
                        .errors
                        .push(format!("Could not save SSH hosts: {error}"));
                    // Refresh from disk before accepting another edit against
                    // stale state, including a partial profile/history update.
                    self.load(&mut update);
                }
            }
        }
        update
    }

    fn load(&self, update: &mut Update) {
        if let Some(path) = &self.history {
            match history::History::load(path) {
                Ok(history) => update.history = Some(history),
                Err(error) => update
                    .errors
                    .push(format!("Could not read recent SSH hosts: {error}")),
            }
        }
        if let Some(path) = &self.profiles {
            match profiles::load(path) {
                Ok(profiles) => update.profiles = Some(profiles),
                Err(error) => update
                    .errors
                    .push(format!("Could not read SSH hosts: {error}")),
            }
        }
    }

    fn edit(&self, change: HostChange, update: &mut Update) -> io::Result<()> {
        match change {
            HostChange::History(change) => update.history = Some(self.change_history(change)?),
            HostChange::Profiles(change, recent) => {
                let path = self.profiles.as_deref().ok_or_else(no_directory)?;
                update.profiles = Some(profiles::change(path, change)?);
                if let Some(recent) = recent {
                    update.history = Some(self.change_history(recent).map_err(|error| {
                        io::Error::other(format!(
                            "Saved hosts changed, but history could not be confirmed: {error}"
                        ))
                    })?);
                }
            }
        }
        Ok(())
    }

    fn change_history(&self, change: history::Change) -> io::Result<history::History> {
        history::History::change(self.history.as_deref().ok_or_else(no_directory)?, change)
    }
}

fn no_directory() -> io::Error {
    io::Error::other("no user config directory")
}

#[cfg(test)]
mod tests;
