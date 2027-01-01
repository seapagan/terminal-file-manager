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

const SAME_HOST_OUT: &str = "/home/tfm/suite/staging/transfers/same-host/out";
const NATIVE_COPY_ROUTE: &str = "Server-side copy (copy-data for regular files)";
const NATIVE_MOVE_ROUTE: &str = "Server-side rename";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the Debian OpenSSH Docker fixture; use tests/fixtures/ssh/run.sh debian"]
async fn same_host_native_routes() {
    let fixture = Fixture::from_env();
    let home = browsing_home(&fixture);
    let observer = fixture.key_login().await;
    let mut browser = same_host_browser(
        &fixture,
        home.path(),
        "native-copy",
        "Advertised extensions: copy",
    );
    same_host_destination(&mut browser, "\x1b[15~", NATIVE_COPY_ROUTE, SAME_HOST_OUT);
    browser.until(&[("File already exists", "k"), ("Job 1: 1 file copied", "")]);
    verify_native_copy(&observer).await;

    select_same_host_source(&mut browser, "native-copy", "native-move");
    same_host_destination(&mut browser, "\x1b[17~", NATIVE_MOVE_ROUTE, SAME_HOST_OUT);
    browser.until(&[("Job 2: 1 file moved", "")]);
    verify_native_move(&observer).await;

    select_same_host_source(&mut browser, "native-move", "cross-move");
    same_host_destination(
        &mut browser,
        "\x1b[17~",
        NATIVE_MOVE_ROUTE,
        "/dev/shm/tfm-same-host",
    );
    browser.finish(&[("Move failed", "q")]);
    assert_remote_bytes(
        &observer,
        b"suite/staging/transfers/same-host/in/cross-move",
        b"cross-device source\n",
    )
    .await;
    assert_absent(&observer, b"/dev/shm/tfm-same-host/cross-move").await;
    observer.disconnect().await.unwrap();
}

async fn verify_native_move(observer: &Session) {
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/same-host/out/native-move",
        b"native move\0\xfe\r\n",
    )
    .await;
    assert_absent(
        observer,
        b"suite/staging/transfers/same-host/in/native-move",
    )
    .await;
}

async fn verify_native_copy(observer: &Session) {
    let payload = b"native copy\0\xff\r\n";
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/same-host/in/native-copy",
        payload,
    )
    .await;
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/same-host/out/native-copy (copy 1)",
        payload,
    )
    .await;
    assert_remote_bytes(
        observer,
        b"suite/staging/transfers/same-host/out/native-copy",
        b"collision sentinel\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the Debian OpenSSH one-slot listener; use tests/fixtures/ssh/run.sh debian"]
async fn same_host_one_slot_stream() {
    const SOURCE: &[u8] = b"suite/staging/transfers/same-host/in/stream-copy";
    const DESTINATION: &[u8] = b"suite/staging/transfers/same-host/out/stream-copy";
    const BYTES: &[u8] = b"client stream\0\xfd\r\n";

    let fixture = Fixture::from_env();
    let home = browsing_home(&fixture);
    let observer = fixture.key_login().await;
    let mut browser = same_host_browser(
        &fixture,
        home.path(),
        "stream-copy",
        "SSH session slots: 1 (reduced)",
    );
    // Shift+F5 still opens the explicit route form. Enter on the native route
    // must leave it open with the copy-data error and must not queue a job.
    same_host_destination(&mut browser, "\x1b[15;2~", NATIVE_COPY_ROUTE, SAME_HOST_OUT);
    browser.until(&[("copy-data is unconfirmed", "")]);
    assert_absent(&observer, DESTINATION).await;
    assert_remote_bytes(&observer, SOURCE, BYTES).await;

    browser.send(b"\x1bOS");
    browser.finish(&[("Client streaming", "\r"), ("Job 1: 1 file copied", "q")]);
    assert_remote_bytes(&observer, SOURCE, BYTES).await;
    assert_remote_bytes(&observer, DESTINATION, BYTES).await;
    check_one_slot_publication(&observer).await;
    observer.disconnect().await.unwrap();
}

async fn check_one_slot_publication(observer: &Session) {
    use terminal_file_manager::ssh::{SftpCommit, SftpStageOptions};

    let (home, _) = observer.list_sftp(None).await.unwrap();
    let destination = [home.as_bytes(), b"/suite/staging/one-slot-published"].concat();
    let stage = observer
        .stage_sftp_destination(
            &destination,
            PAYLOAD,
            PAYLOAD.len() as u64,
            SftpStageOptions::default(),
            None,
        )
        .await
        .unwrap();
    stage
        .commit(&destination, SftpCommit::Publish, None)
        .await
        .unwrap();
    assert_remote_bytes(observer, &destination, PAYLOAD).await;
}

fn same_host_browser(
    fixture: &Fixture,
    home: &Path,
    source: &str,
    session_marker: &str,
) -> Browser {
    let mut browser = transfer_browser(fixture, home, home);
    open_transfer_pane(&mut browser, fixture, "local-marker");
    let clear = "\x7f".repeat("transfers".len());
    let enter_same_host = format!("\x1bm/{clear}same-host\r\x1b[B\r");
    let select_source = format!("/{source}\r\x01");
    browser.until(&[
        ("transfer-ready", &enter_same_host),
        ("in/", "/in\r\x1b[B\r"),
        (source, "\x1bs"),
        (session_marker, "\r"),
        (source, &select_source),
    ]);
    browser
}

fn select_same_host_source(browser: &mut Browser, previous: &str, source: &str) {
    let clear = "\x7f".repeat(previous.len());
    browser.send(format!("/{clear}{source}\r\x01").as_bytes());
}

fn same_host_destination(browser: &mut Browser, operation: &str, route: &str, path: &str) {
    browser.send(operation.as_bytes());
    let destination = format!("\x01{path}\r");
    browser.until(&[(route, &destination)]);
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
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let private = tree.join("private");
        fs::DirBuilder::new().mode(0o700).create(&private).unwrap();
        let child = private.join("child");
        fs::write(&child, b"private directory payload\0\xff").unwrap();
        fs::set_permissions(child, fs::Permissions::from_mode(0o644)).unwrap();
        nix::unistd::mkfifo(&tree.join("named-pipe"), nix::sys::stat::Mode::S_IRUSR).unwrap();
    }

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
        assert!(!tree.join("private").exists());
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
    let (command, restoration) = transfer_command(fixture, home, outbox);
    Browser::new(command, restoration)
}

pub(super) fn transfer_command(
    fixture: &Fixture,
    home: &Path,
    outbox: &Path,
) -> (portable_pty::CommandBuilder, &'static [u8]) {
    write_hashed_host(
        &home.join(".ssh/known_hosts"),
        &format!("[{}]:{}", fixture.host, fixture.port),
        &fixture.host_key,
    );
    let mut command = browsing_command(home);
    command.get_argv_mut()[1] = outbox.into();
    interop_terminal(command)
}

fn upload(browser: &mut Browser, fixture: &Fixture) {
    open_transfer_pane(browser, fixture, NAME);
    browser.until(&[
        ("transfer-ready", "\t\x1bm/roundtrip-file\r\x01\x1b[17~"),
        ("F3 Destination", "\x1bOR"),
        ("To: sftp://", "\r"),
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
    let merge = observer
        .lstat_sftp(b"suite/staging/transfers/partial-tree")
        .await
        .unwrap();
    assert_eq!(merge.permissions.map(|mode| mode & 0o777), Some(0o755));
    #[cfg(unix)]
    {
        let private = observer
            .lstat_sftp(b"suite/staging/transfers/partial-tree/private")
            .await
            .unwrap();
        assert_eq!(private.permissions.map(|mode| mode & 0o777), Some(0o700));
        assert_remote_bytes(
            observer,
            b"suite/staging/transfers/partial-tree/private/child",
            b"private directory payload\0\xff",
        )
        .await;
    }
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

pub(super) async fn assert_remote_bytes(observer: &Session, path: &[u8], expected: &[u8]) {
    let actual = observer
        .read_sftp_range(path, 0, 4096, None)
        .await
        .unwrap_or_else(|error| panic!("read SFTP path {}: {error}", path.escape_ascii()));
    assert_eq!(actual, expected, "SFTP path {}", path.escape_ascii());
}

async fn assert_remote_absent(observer: &Session) {
    assert_absent(observer, REMOTE).await;
}

pub(super) async fn assert_absent(observer: &Session, path: &[u8]) {
    let result = observer.lstat_sftp(path).await;
    assert!(
        matches!(&result, Err(error) if error.kind() == io::ErrorKind::NotFound),
        "expected SFTP path {} to be absent, got {result:?}",
        path.escape_ascii()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires both Docker SSH peers; use tests/fixtures/ssh/run.sh debian"]
async fn explicit_two_server_relay() {
    const ORIGINAL: &[u8] = b"suite/staging/transfers/relay-source";
    const PUBLISHED: &[u8] = b"suite/staging/transfers/relay-source (copy 1)";
    let source = Fixture::from_env();
    let destination = Fixture {
        host: "relay".into(),
        ..Fixture::from_env()
    };
    let source_observer = source.key_login().await;
    let destination_observer = destination.key_login().await;
    let home = browsing_home(&source);
    let mut browser = transfer_browser(&source, home.path(), home.path());
    let known = home.path().join(".ssh/known_hosts");
    let mut hosts = fs::read_to_string(&known).unwrap();
    use std::fmt::Write as _;
    writeln!(
        hosts,
        "[relay]:2022 {}",
        destination.host_key.to_openssh().unwrap()
    )
    .unwrap();
    fs::write(known, hosts).unwrap();

    open_transfer_pane(&mut browser, &source, "local-marker");
    open_transfer_pane(&mut browser, &destination, "transfer-ready");
    browser.until(&[
        ("transfer-ready", "\t/relay-source\r\x01\x1b[17;2~"),
        ("Client relay", "\x1b"),
    ]);
    assert_remote_bytes(&source_observer, ORIGINAL, b"relay payload\0\xff\r\n").await;
    assert_absent(&destination_observer, PUBLISHED).await;

    browser.send(b"\x1b[17;2~");
    browser.until(&[
        ("Client relay", "\x1bOQ"),
        ("Verification: SHA-256 + metadata", "\r"),
    ]);
    browser.finish(&[("File already exists", "k"), ("Job 1: 1 file moved", "q")]);

    assert_absent(&source_observer, ORIGINAL).await;
    assert_remote_bytes(
        &destination_observer,
        ORIGINAL,
        b"independent relay sentinel\n",
    )
    .await;
    assert_remote_bytes(&destination_observer, PUBLISHED, b"relay payload\0\xff\r\n").await;
    source_observer.disconnect().await.unwrap();
    destination_observer.disconnect().await.unwrap();
}
