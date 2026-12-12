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
    Reset,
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
    if matches!(*route.borrow_and_update(), Route::Reject | Route::Freeze) {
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
    if *route.borrow() == Route::Reset {
        socket.set_zero_linger().expect("enable abortive TCP close");
    }
}

#[tokio::test]
async fn abortive_close_resets_the_existing_tcp_stream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy = Proxy::start("127.0.0.1".into(), listener.local_addr().unwrap().port()).await;
    let mut client = TcpStream::connect(("127.0.0.1", proxy.port)).await.unwrap();
    let (mut upstream, _) = tokio::time::timeout(crate::LIMIT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    upstream.write_all(b"x").await.unwrap();
    let mut byte = [0];
    tokio::time::timeout(crate::LIMIT, client.read_exact(&mut byte))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&byte, b"x");
    proxy.change(Route::Reset);
    let error = tokio::time::timeout(crate::LIMIT, client.read(&mut byte))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
}

use crate::interoperability::terminal_driver;
use std::time::{Duration, Instant};

pub(super) struct Browser {
    tty: terminal_driver::Session,
    script: terminal_driver::Script,
    transcript: Vec<u8>,
    deadline: Instant,
}

impl Browser {
    pub fn new(command: portable_pty::CommandBuilder, restoration: &'static [u8]) -> Self {
        Self::with_budget(command, restoration, Duration::from_secs(30))
    }

    pub fn with_budget(
        command: portable_pty::CommandBuilder,
        restoration: &'static [u8],
        budget: Duration,
    ) -> Self {
        let tty = terminal_driver::Session::open_with_restoration(command, restoration).unwrap();
        Self {
            script: tty.script(),
            tty,
            transcript: Vec::new(),
            deadline: Instant::now() + budget,
        }
    }

    pub fn until(&mut self, steps: &[(&str, &str)]) {
        // A later script can observe a partial redraw of the same screen.
        self.script.step = 0;
        while self.script.step < steps.len() {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "waiting for marker {:?}; terminal tail: {:?}",
                steps.get(self.script.step).map(|(marker, _)| marker),
                self.tail(),
            );
            let eof = self
                .tty
                .read_step(
                    remaining.min(Duration::from_millis(20)),
                    &mut self.script,
                    steps,
                    &mut self.transcript,
                    false,
                )
                .unwrap();
            assert!(
                !eof,
                "PTY ended before step {:?}; terminal tail: {:?}",
                steps.get(self.script.step).map(|(marker, _)| marker),
                self.tail(),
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
        self.script.step = 0;
        if let Err(error) = self.tty.drive_script(
            &mut self.script,
            steps,
            self.deadline,
            &mut self.transcript,
            false,
        ) {
            panic!(
                "PTY session failed: {error}; terminal tail: {:?}",
                self.tail()
            );
        }
    }
    fn tail(&self) -> std::borrow::Cow<'_, str> {
        let start = self.transcript.len().saturating_sub(4096);
        String::from_utf8_lossy(&self.transcript[start..])
    }
}
