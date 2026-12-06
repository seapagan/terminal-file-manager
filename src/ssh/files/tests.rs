use std::sync::mpsc;

use tokio::sync::oneshot;

use super::*;

#[tokio::test]
async fn cancelled_waiter_keeps_stalled_work_bounded() {
    static SLOTS: Semaphore = Semaphore::const_new(1);
    let (entered, started) = oneshot::channel();
    let (release, blocked) = mpsc::channel();
    let waiting = tokio::spawn(run(&SLOTS, Duration::from_secs(5), move || {
        entered.send(()).unwrap();
        blocked.recv().map_err(io::Error::other)
    }));
    started.await.unwrap();

    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    let result: io::Result<()> = run(&SLOTS, Duration::from_millis(30), || {
        panic!("cancelled caller prematurely released the worker slot")
    })
    .await;
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);

    release.send(()).unwrap();
    run::<_, io::Error>(&SLOTS, Duration::from_secs(5), || Ok(()))
        .await
        .unwrap();
}

#[cfg(unix)]
#[test]
fn rejects_fifo_and_dangling_symlink() {
    use std::os::unix::fs::symlink;

    use nix::{sys::stat::Mode, unistd::mkfifo};

    let temp = tempfile::tempdir().unwrap();
    let fifo = temp.path().join("fifo");
    let link = temp.path().join("link");
    let missing = temp.path().join("missing");
    mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    symlink(&fifo, &link).unwrap();
    for path in [&fifo, &link] {
        assert_eq!(
            regular(path).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    fs::remove_file(&fifo).unwrap();
    assert!(regular(&missing).unwrap().is_none());
    assert_eq!(regular(&link).unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[cfg(unix)]
#[test]
fn a_fifo_replacement_after_metadata_is_rejected_by_the_opened_handle() {
    use nix::{sys::stat::Mode, unistd::mkfifo};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("identity");
    fs::write(&path, "old file").unwrap();
    check_regular(&fs::metadata(&path).unwrap()).unwrap();
    fs::remove_file(&path).unwrap();
    mkfifo(&path, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();

    let (complete, opened) = mpsc::channel();
    std::thread::spawn(move || {
        complete.send(open_regular(&path)).unwrap();
    });
    let result = opened.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[cfg(unix)]
#[test]
fn lock_files_never_open_a_symbolic_link() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let lock = temp.path().join("lock");
    let target = temp.path().join("target");
    fs::write(&target, b"untouched").unwrap();
    symlink(&target, &lock).unwrap();
    assert!(lock_file(&lock).is_err());
    assert!(read_without_links(&lock).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"untouched");
}
