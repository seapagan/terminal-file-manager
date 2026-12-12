use super::{Fixture, browsing_command, browsing_home, interop_terminal, write_hashed_host};
use crate::proxy::Browser;
use std::{fs, io, path::Path};
use terminal_file_manager::ssh::Session;

const NAME: &str = "roundtrip-file";
#[cfg(unix)]
const REMOTE: &[u8] = b"suite/staging/transfers/roundtrip-file;'\xff";
#[cfg(not(unix))]
const REMOTE: &[u8] = b"suite/staging/transfers/roundtrip-file";
const PAYLOAD: &[u8] = b"TFM fixture round trip\0\xff\r\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a writable Docker SSH fixture; use tests/fixtures/ssh/run.sh"]
async fn local_ssh_moves_round_trip() {
    let fixture = Fixture::from_env();
    let browser_home = browsing_home(&fixture);
    let outbox = browser_home.path().join("outbox");
    fs::create_dir(&outbox).unwrap();
    let local = outbox.join(roundtrip_name());
    fs::write(&local, PAYLOAD).unwrap();
    let tree = partial_source(&outbox);

    let observer = fixture.key_login().await;
    assert_remote_absent(&observer).await;
    let mut browser = transfer_browser(&fixture, browser_home.path(), &outbox);
    upload(&mut browser, &fixture);
    assert!(
        !local.exists(),
        "completed upload move retained its native source"
    );
    assert_remote_bytes(&observer, REMOTE, PAYLOAD).await;

    download(&mut browser);
    assert_eq!(fs::read(local).unwrap(), PAYLOAD);
    assert_remote_absent(&observer).await;
    copy_to_local(&mut browser);
    assert_eq!(
        fs::read(outbox.join("copy-source")).unwrap(),
        b"copy fixture\n"
    );
    assert_remote_bytes(
        &observer,
        b"suite/staging/transfers/copy-source",
        b"copy fixture\n",
    )
    .await;

    #[cfg(unix)]
    if super::enabled("RELATIVE_READLINK") {
        copy_broken_link(&mut browser, &outbox, &observer).await;
    }

    partial_move(browser);
    verify_partial_move(&tree, &observer).await;
    observer.disconnect().await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the stock OpenSSH Docker fixture; use tests/fixtures/ssh/run.sh"]
async fn openssh_uploads_symlinks() {
    use std::os::unix::{ffi::OsStrExt as _, fs::symlink};

    const RELATIVE: &[u8] = b"./suite/staging/symlink-order-\xff";
    const ABSOLUTE: &[u8] = b"/home/tfm/suite/staging/symlink-order-absolute";
    let fixture = Fixture::from_env();
    let browser_home = browsing_home(&fixture);
    let outbox = browser_home.path().join("outbox");
    fs::create_dir(&outbox).unwrap();
    // Both Debian ports share the same server filesystem.
    let copy_name = format!("link-copy-{}", fixture.port);
    let move_name = format!("link-move-{}", fixture.port);
    let copy = outbox.join(&copy_name);
    let moved = outbox.join(&move_name);
    symlink(std::ffi::OsStr::from_bytes(RELATIVE), &copy).unwrap();
    symlink(std::ffi::OsStr::from_bytes(ABSOLUTE), &moved).unwrap();

    let observer = fixture.key_login().await;
    let mut browser = transfer_browser(&fixture, browser_home.path(), &outbox);
    open_transfer_pane(&mut browser, &fixture, &copy_name);
    let copy_keys = format!("\t/{copy_name}\r\x01\x1b[15~");
    browser.until(&[("transfer-ready", &copy_keys), ("Job 1: 1 file copied", "")]);
    assert_uploaded_link(&observer, &copy_name, RELATIVE, b"relative sentinel\n").await;
    assert_eq!(
        fs::read_link(copy).unwrap().as_os_str().as_bytes(),
        RELATIVE
    );

    let clear = "\x7f".repeat(copy_name.len());
    let move_keys = format!("/{clear}{move_name}\r\x01\x1b[17~");
    browser.send(move_keys.as_bytes());
    browser.finish(&[("Job 2: 1 file moved", "q")]);
    assert_uploaded_link(&observer, &move_name, ABSOLUTE, b"absolute sentinel\n").await;
    assert_eq!(
        fs::symlink_metadata(moved).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );

    observer.disconnect().await.unwrap();
}

#[cfg(unix)]
async fn assert_uploaded_link(observer: &Session, name: &str, target: &[u8], sentinel: &[u8]) {
    use russh_sftp::protocol::FileType;

    let path = format!("suite/staging/transfers/{name}");
    let path = path.as_bytes();
    let attrs = observer.lstat_sftp(path).await.unwrap();
    assert_eq!(attrs.file_type(), FileType::Symlink);
    assert_eq!(
        observer.read_link_sftp(path).await.unwrap().as_bytes(),
        target
    );
    if !target.starts_with(b"/") {
        let error = observer.stat_sftp(path).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }

    // A reversed request would use the target as the new path from the SFTP cwd.
    let attrs = observer.lstat_sftp(target).await.unwrap();
    assert_eq!(attrs.file_type(), FileType::File);
    assert_remote_bytes(observer, target, sentinel).await;
}

fn partial_source(outbox: &Path) -> std::path::PathBuf {
    let tree = outbox.join("partial-tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("conflict"), b"retain this source").unwrap();
    fs::write(tree.join("new-file"), b"move this source").unwrap();
    #[cfg(unix)]
    nix::unistd::mkfifo(&tree.join("named-pipe"), nix::sys::stat::Mode::S_IRUSR).unwrap();

    tree
}

async fn verify_partial_move(tree: &Path, observer: &Session) {
    assert_eq!(
        fs::read(tree.join("conflict")).unwrap(),
        b"retain this source"
    );
    assert!(!tree.join("new-file").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        assert!(
            fs::symlink_metadata(tree.join("named-pipe"))
                .unwrap()
                .file_type()
                .is_fifo()
        );
        let missing = observer
            .lstat_sftp(b"suite/staging/transfers/partial-tree/named-pipe")
            .await
            .unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
    verify_partial_destination(observer).await;
}

fn roundtrip_name() -> &'static std::ffi::OsStr {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        std::ffi::OsStr::from_bytes(b"roundtrip-file;'\xff")
    }
    #[cfg(not(unix))]
    std::ffi::OsStr::new(NAME)
}

#[cfg(unix)]
async fn copy_broken_link(browser: &mut Browser, outbox: &Path, observer: &Session) {
    use std::os::unix::ffi::OsStrExt as _;

    let remote = b"suite/staging/transfers/transfer-link";
    let expected = observer.read_link_sftp(remote).await.unwrap();
    browser.send(replace_filter("transfer-link", "\x1b[15~").as_bytes());
    browser.until(&[("Job 4: 1 file copied", "")]);
    let actual = fs::read_link(outbox.join("transfer-link")).unwrap();
    assert_eq!(actual.as_os_str().as_bytes(), expected.as_bytes());
    assert!(!outbox.join("transfer-link").exists());
    assert_eq!(observer.read_link_sftp(remote).await.unwrap(), expected);
}

fn transfer_browser(fixture: &Fixture, home: &Path, outbox: &Path) -> Browser {
    write_hashed_host(
        &home.join(".ssh/known_hosts"),
        &format!("[{}]:{}", fixture.host, fixture.port),
        &fixture.host_key,
    );
    let mut command = browsing_command(home);
    command.get_argv_mut()[1] = outbox.into();
    let (command, restoration) = interop_terminal(command);
    Browser::new(command, restoration)
}

fn upload(browser: &mut Browser, fixture: &Fixture) {
    open_transfer_pane(browser, fixture, NAME);
    browser.until(&[
        ("transfer-ready", "\t\x1bm/roundtrip-file\r\x01\x1b[17~"),
        ("F3 Destination", "\x1bOR"),
        ("Destination: SSH", "\r"),
        ("Job 1: 1 file moved", ""),
    ]);
}

fn open_transfer_pane(browser: &mut Browser, fixture: &Fixture, local_marker: &str) {
    let auth = format!(
        "{}@{}:{}\t\x1b[C\t~/.ssh/fixture-identity\r",
        fixture.user, fixture.host, fixture.port,
    );
    browser.until(&[
        (local_marker, "\t\x1bs"),
        ("Authentication", &auth),
        ("suite/", "/suite\r\x1b[B\r"),
        ("staging/", "/staging\r\x1b[B\r"),
        ("transfers/", "/transfers\r\x1b[B\r"),
    ]);
}

fn download(browser: &mut Browser) {
    // Restoring the split must reveal the refreshed remote listing without a manual reload.
    browser.send(b"\x1bm");
    browser.until(&[
        (NAME, "\t/roundtrip-file\r\x01\x1b[17~"),
        ("Job 2: 1 file moved", ""),
    ]);
}

fn copy_to_local(browser: &mut Browser) {
    browser.send(replace_filter("copy-source", "\x1b[15~").as_bytes());
    browser.until(&[("Job 3: 1 file copied", "")]);
}

fn partial_move(mut browser: Browser) {
    let keys = format!("\t{}", replace_filter("partial-tree", "\x1b[17~"));
    browser.send(keys.as_bytes());
    browser.finish(&[
        ("File already exists", "s\x1b[20~"),
        ("Partial result", "\x1b[20~q"),
    ]);
}

fn replace_filter(name: &str, operation: &str) -> String {
    format!("/{}{name}\r\x01{operation}", "\x7f".repeat(NAME.len()))
}

async fn verify_partial_destination(observer: &Session) {
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/partial-tree/conflict",
        b"keep remote contents\n",
    )
    .await;
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/partial-tree/new-file",
        b"move this source",
    )
    .await;
}

async fn assert_remote_bytes(observer: &Session, path: &[u8], expected: &[u8]) {
    assert_eq!(
        observer.read_sftp_range(path, 0, 4096, None).await.unwrap(),
        expected
    );
}

async fn assert_remote_absent(observer: &Session) {
    let error = observer.lstat_sftp(REMOTE).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
}
