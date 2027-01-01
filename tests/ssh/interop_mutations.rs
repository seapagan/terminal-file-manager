//! Standalone mutations over the extension-free OpenSSH listener.
use super::{
    Fixture, Session, browsing_home,
    transfers::{assert_absent, assert_remote_bytes, transfer_command},
};
use crate::proxy::Browser;
use russh_sftp::protocol::FileType;
use std::time::Duration;

const ROOT: &[u8] = b"suite/staging/mutations/";
const SENTINEL: &[u8] = b"outside sentinel\0\xfe\r\n";
const MODE_TARGET: &[u8] = b"mode target\0\xff\r\n";
const DELETE_PAYLOAD: &[u8] = b"delete payload\0\xfd\r\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated extension-free OpenSSH mutation fixture"]
async fn standalone_mutations() {
    let fixture = Fixture::from_env();
    let observer_port = std::env::var("TFM_SSH_INTEROP_MUTATION_OBSERVER_PORT")
        .expect("use the fixture's independent observation listener")
        .parse()
        .unwrap();
    let home = browsing_home(&fixture);
    let mut browser = open_mutations(&fixture, home.path());
    let observer = Fixture {
        port: observer_port,
        ..fixture
    }
    .key_login()
    .await;

    create_and_rename(&mut browser, &observer).await;
    change_permissions(&mut browser, &observer).await;
    permanently_delete(&mut browser, &observer).await;

    browser.send(b"q");
    browser.finish(&[]);
    assert_remote_bytes(&observer, &path(b"sentinel"), SENTINEL).await;
    assert_attrs(&observer, b"sentinel", FileType::File, Some(0o640)).await;
    observer.disconnect().await.unwrap();
}

fn open_mutations(fixture: &Fixture, home: &std::path::Path) -> Browser {
    let (command, restoration) = transfer_command(fixture, home, home);
    // The one-slot listener serialises both previews and the guarded deletion walk.
    let mut browser = Browser::with_budget(command, restoration, Duration::from_secs(55));
    open_staging(&mut browser, fixture);
    browser.until(&[
        ("mutations/", "/mutations\r\x1b[B\r"),
        ("delete-tree/", "\x1bs"),
        ("SSH session slots: 1 (reduced)", "\r"),
    ]);
    browser
}

fn open_staging(browser: &mut Browser, fixture: &Fixture) {
    let auth = format!(
        "{}@{}:{}\t\x1b[C\t~/.ssh/fixture-identity\r",
        fixture.user, fixture.host, fixture.port,
    );
    browser.until(&[
        ("local-marker", "\t\x1bs"),
        ("Authentication", &auth),
        ("suite/", "/suite\r\x1b[B\r"),
        ("staging/", "/staging\r\x1b[B\r"),
    ]);
}

async fn create_and_rename(browser: &mut Browser, observer: &Session) {
    assert_absent(observer, &path(b"created-dir")).await;
    assert_absent(observer, &path(b"created-file")).await;
    assert_absent(observer, &path("renamed-界".as_bytes())).await;
    browser.send(b"\x1b[18~");
    browser.until(&[
        ("Create directory", "created-dir\r"),
        ("Job 1: 1 directory created", "\x1bn"),
        ("Create empty file", "created-file\r"),
        ("Job 2: 1 file created", ""),
    ]);
    assert_attrs(observer, b"created-dir", FileType::Dir, None).await;
    assert_remote_bytes(observer, &path(b"created-file"), b"").await;
    select(browser, "", "created-file", "\x1br");
    browser.until(&[
        ("New name", "\x01renamed-界\r"),
        ("Job 3: 1 entry renamed", ""),
    ]);
    assert_absent(observer, &path(b"created-file")).await;
    assert_remote_bytes(observer, &path("renamed-界".as_bytes()), b"").await;
}

async fn change_permissions(browser: &mut Browser, observer: &Session) {
    assert_attrs(observer, b"attributes-dir", FileType::Dir, Some(0o750)).await;
    select(browser, "created-file", "attributes-file", "\x1ba");
    restore_file_permissions(browser, observer, &path(b"attributes-file"), 4).await;
    select(browser, "attributes-file", "attributes-dir", "\x1ba");
    browser.until(&[
        ("Permissions (octal)", "\x010700\r"),
        ("Job 6: 1 entry updated", ""),
    ]);
    assert_attrs(observer, b"attributes-dir", FileType::Dir, Some(0o700)).await;
}

async fn restore_file_permissions(browser: &mut Browser, observer: &Session, file: &[u8], job: u8) {
    assert_mode(observer, file, 0o640).await;
    browser.until(&[
        ("Permissions (octal)", "\x010000\r"),
        (&format!("Job {job}: 1 entry updated"), ""),
    ]);
    assert_mode(observer, file, 0o000).await;
    browser.send(b"\x1ba");
    browser.until(&[
        ("Permissions (octal)", "\x010600\r"),
        (&format!("Job {}: 1 entry updated", job + 1), ""),
    ]);
    assert_mode(observer, file, 0o600).await;
    assert_remote_bytes(observer, file, MODE_TARGET).await;
}

async fn assert_mode(observer: &Session, file: &[u8], mode: u32) {
    let attrs = observer.lstat_sftp(file).await.unwrap();
    assert_eq!(attrs.file_type(), FileType::File);
    assert_eq!(attrs.permissions.unwrap() & 0o7777, mode);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated SFTPGo 2.8 local-storage fixture"]
async fn sftpgo_restores_unreadable_file_permissions() {
    let fixture = Fixture::from_env();
    let observer = fixture.key_login().await;
    let home = browsing_home(&fixture);
    let (command, restoration) = transfer_command(&fixture, home.path(), home.path());
    let mut browser = Browser::new(command, restoration);
    open_staging(&mut browser, &fixture);
    browser.until(&[
        ("transfers/", "/transfers\r\x1b[B\r"),
        ("transfer-ready", "/attributes-file\r\x01\x1ba"),
    ]);
    restore_file_permissions(
        &mut browser,
        &observer,
        b"suite/staging/transfers/attributes-file",
        1,
    )
    .await;
    browser.send(b"q");
    browser.finish(&[]);
    assert_remote_bytes(
        &observer,
        b"suite/staging/transfers/copy-source",
        b"copy fixture\n",
    )
    .await;
    observer.disconnect().await.unwrap();
}

async fn permanently_delete(browser: &mut Browser, observer: &Session) {
    select(browser, "attributes-dir", "delete-tree", "\x1bd");
    browser.until(&[("2 files, 1 directory", "\r")]);
    assert_delete_tree(observer).await;

    browser.send(b"\x1bd");
    browser.until(&[("2 files, 1 directory", "D"), ("permanently deleted", "")]);
    for leaf in [
        b"delete-tree/payload".as_slice(),
        b"delete-tree/link",
        b"delete-tree",
    ] {
        assert_absent(observer, &path(leaf)).await;
    }
}

async fn assert_delete_tree(observer: &Session) {
    assert_attrs(observer, b"delete-tree", FileType::Dir, None).await;
    assert_remote_bytes(observer, &path(b"delete-tree/payload"), DELETE_PAYLOAD).await;
    let target = observer
        .read_link_sftp(&path(b"delete-tree/link"))
        .await
        .unwrap();
    assert_eq!(target.as_bytes(), b"../sentinel");
}

fn select(browser: &mut Browser, previous: &str, name: &str, key: &str) {
    let clear = "\x7f".repeat(previous.len());
    browser.send(format!("/{clear}{name}\r\x01{key}").as_bytes());
}

async fn assert_attrs(observer: &Session, leaf: &[u8], kind: FileType, mode: Option<u32>) {
    let attrs = observer.lstat_sftp(&path(leaf)).await.unwrap();
    assert_eq!(attrs.file_type(), kind);
    if let Some(mode) = mode {
        assert_eq!(attrs.permissions.unwrap() & 0o7777, mode);
    }
}

fn path(leaf: &[u8]) -> Vec<u8> {
    [ROOT, leaf].concat()
}
