//! Local transport interruption for the existing SSH server fixtures.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    sync::watch,
    task::{JoinHandle, JoinSet},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Route {
    Relay,
    Reject,
    Freeze,
}

pub(super) struct Proxy {
    pub port: u16,
    attempts: Arc<AtomicUsize>,
    route: watch::Sender<Route>,
    task: JoinHandle<()>,
}

impl Proxy {
    pub async fn start(host: String, port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (route, changes) = watch::channel(Route::Relay);
        let attempts = Arc::new(AtomicUsize::new(0));
        let task = tokio::spawn(run(listener, changes, (host, port), attempts.clone()));
        Self {
            port: address.port(),
            attempts,
            route,
            task,
        }
    }

    pub fn change(&self, route: Route) {
        self.route.send(route).unwrap();
    }

    pub fn attempts(&self) -> usize {
        self.attempts.load(Ordering::Relaxed)
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    listener: TcpListener,
    route: watch::Receiver<Route>,
    upstream: (String, u16),
    attempts: Arc<AtomicUsize>,
) {
    let mut streams = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.unwrap();
                attempts.fetch_add(1, Ordering::Relaxed);
                streams.spawn(relay(socket, route.clone(), upstream.clone()));
            }
            _ = streams.join_next(), if !streams.is_empty() => {}
        }
    }
}

async fn relay(mut socket: TcpStream, mut route: watch::Receiver<Route>, upstream: (String, u16)) {
    if *route.borrow_and_update() != Route::Relay {
        return;
    }
    let Ok(mut server) = TcpStream::connect((upstream.0.as_str(), upstream.1)).await else {
        return;
    };
    tokio::select! {
        _ = copy_bidirectional(&mut socket, &mut server) => return,
        _ = route.changed() => {}
    }
    if *route.borrow_and_update() == Route::Freeze {
        let _ = route.changed().await;
    }
}

use crate::interoperability::terminal_driver;
use std::time::{Duration, Instant};

pub(super) struct Browser {
    tty: terminal_driver::Session,
    transcript: Vec<u8>,
    deadline: Instant,
}

impl Browser {
    pub fn new(command: portable_pty::CommandBuilder, restoration: &'static [u8]) -> Self {
        Self {
            tty: terminal_driver::Session::open_with_restoration(command, restoration).unwrap(),
            transcript: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(30),
        }
    }

    pub fn until(&mut self, steps: &[(&str, &str)]) {
        let mut script = self.tty.script();
        while script.step < steps.len() {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "waiting for {:?}",
                steps.get(script.step)
            );
            assert!(
                !self
                    .tty
                    .read_step(
                        remaining.min(Duration::from_millis(20)),
                        &mut script,
                        steps,
                        &mut self.transcript,
                        false
                    )
                    .unwrap()
            );
        }
    }

    pub fn send(&mut self, input: &[u8]) {
        use std::io::Write;
        let writer = self.tty.writer.as_mut().unwrap();
        writer.write_all(input).unwrap();
        writer.flush().unwrap();
    }

    pub fn finish(mut self, steps: &[(&str, &str)]) {
        self.tty
            .drive(steps, self.deadline, &mut self.transcript, false)
            .unwrap();
    }
}
