use std::{
    fs::File,
    os::fd::AsRawFd,
    process::Command,
    sync::{TryLockError, mpsc},
    thread,
};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use portable_pty::{PtySize, native_pty_system};

use super::interoperability::terminal_driver::{PTY_SPAWN, with_pty_spawn_lock};

#[test]
fn fixture_spawn_waits_for_the_pty_slave_to_be_close_on_exec() {
    thread::scope(|scope| {
        let (observed, contender) = mpsc::channel();
        let (worker, _pair, _slave) = with_pty_spawn_lock(|| {
            let pair = native_pty_system().openpty(PtySize::default()).unwrap();
            let slave = File::open(pair.master.tty_name().unwrap()).unwrap();
            let fd = slave.as_raw_fd().to_string();
            // Recreate openpty's inheritable slave during the setup window.
            fcntl(&slave, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
            let worker = scope.spawn(move || {
                let was_locked = matches!(PTY_SPAWN.try_lock(), Err(TryLockError::WouldBlock));
                observed.send(was_locked).unwrap();
                with_pty_spawn_lock(|| {
                    Command::new("/bin/sh")
                        .args(["-c", "test ! -t \"$1\"", "check-pty-slave", &fd])
                        .spawn()
                })
                .unwrap()
                .wait()
                .unwrap()
            });
            let was_locked = contender.recv().unwrap();
            fcntl(&slave, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).unwrap();
            assert!(was_locked, "fixture spawn could overlap PTY setup");
            (worker, pair, slave)
        });
        assert!(
            worker.join().unwrap().success(),
            "fixture inherited the PTY slave"
        );
    });
}
