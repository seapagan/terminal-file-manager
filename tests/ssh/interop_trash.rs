//! Freedesktop recovery on the disposable Debian OpenSSH server.
use super::{
    Fixture, Session, browsing_home,
    transfers::{assert_absent, assert_remote_bytes, transfer_command},
};
use crate::proxy::Browser;
use russh_sftp::protocol::FileType;
use std::{io, path::Path, process::Command, time::Duration};

const HOME_TRASH: &str = "/home/tfm/.local/share/Trash";
const HOME_LINK: &[u8] = b"/home/tfm/suite/staging/trash-home/home-link %";
const VOLUME_LINK: &[u8] = b"/dev/shm/tfm-same-host/trash-volume/volume-link %";
const SENTINEL: &[u8] = b"/home/tfm/suite/staging/trash-sentinel";
const RESTRICTED: &[u8] = b"/home/tfm/suite/staging/trash-home/restricted-entry";
const CROSS_VOLUME: &[u8] = b"/dev/tfm-trash-denied/cross-volume-entry";
const TARGET: &[u8] = b"../missing-trash-target";
const TRASH: &str = "\x1b[19~";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the disposable Debian Trash fixture"]
async fn writable_home_trash_initializes_and_restores_broken_link() {
    let fixture = Fixture::from_env();
    let observer = fixture.key_login().await;
    assert_absent(&observer, b"/home/tfm/.local").await;
    assert_absent(&observer, HOME_TRASH.as_bytes()).await;
    let home = browsing_home(&fixture);
    let mut browser = connected_browser(&fixture, home.path());
    enter_home(&mut browser, "home-link %");
    trash_and_restore(&fixture, &observer, browser, HOME_LINK, "home").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the disposable Debian Trash fixture"]
async fn volume_trash_restores_broken_link() {
    let fixture = Fixture::from_env();
    let observer = fixture.key_login().await;
    let home = browsing_home(&fixture);
    let mut browser = connected_browser(&fixture, home.path());
    enter_dev(&mut browser);
    browser.until(&[
        ("shm/", "/shm\r\x1b[B\r"),
        ("tfm-same-host/", "/tfm-same-host\r\x1b[B\r"),
        ("trash-volume/", "/trash-volume\r\x1b[B\r"),
        ("volume-link %", "/volume-link\r\x01"),
    ]);
    trash_and_restore(&fixture, &observer, browser, VOLUME_LINK, "volume").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the disposable Debian Trash fixture"]
async fn restricted_trash_preserves_source() {
    let fixture = Fixture::from_env();
    let observer = fixture.key_login().await;
    let home_store_exists = has_home_store(&observer).await;
    let restricted = Fixture {
        port: std::env::var("TFM_SSH_INTEROP_TRASH_RESTRICTED_PORT")
            .expect("use the Debian Trash fixture launcher")
            .parse()
            .unwrap(),
        ..fixture
    };
    let home = browsing_home(&restricted);
    let mut browser = connected_browser(&restricted, home.path());
    enter_home(&mut browser, "restricted-entry");
    refuse_trash(browser);
    assert_remote_bytes(&observer, RESTRICTED, b"restricted entry\n").await;
    assert_unchanged_store(&observer, home_store_exists).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the disposable Debian Trash fixture"]
async fn unavailable_volume_preserves_source() {
    let fixture = Fixture::from_env();
    let observer = fixture.key_login().await;
    let home_store_exists = has_home_store(&observer).await;
    let home = browsing_home(&fixture);
    let mut browser = connected_browser(&fixture, home.path());
    enter_dev(&mut browser);
    browser.until(&[
        ("tfm-trash-denied/", "/tfm-trash-denied\r\x1b[B\r"),
        ("cross-volume-entr", "/cross-volume-entry\r\x01"),
    ]);
    refuse_trash(browser);
    assert_remote_bytes(&observer, CROSS_VOLUME, b"cross-volume entry\n").await;
    assert_unchanged_store(&observer, home_store_exists).await;
}

fn connected_browser(fixture: &Fixture, home: &Path) -> Browser {
    let (command, restoration) = transfer_command(fixture, home, home);
    let mut browser = Browser::with_budget(command, restoration, Duration::from_secs(32));
    let auth = format!(
        "{}@{}:{}\t\x1b[C\t~/.ssh/fixture-identity\r",
        fixture.user, fixture.host, fixture.port,
    );
    browser.until(&[
        ("local-marker", "\t\x1bs"),
        ("Authentication", &auth),
        ("suite/", ""),
    ]);
    browser
}

fn enter_home(browser: &mut Browser, leaf: &str) {
    browser.send(b"/suite\r\x1b[B\r");
    browser.until(&[
        ("staging/", "/staging\r\x1b[B\r"),
        ("trash-home/", "/trash-home\r\x1b[B\r"),
        (leaf, &format!("/{leaf}\r\x01")),
    ]);
}

fn enter_dev(browser: &mut Browser) {
    browser.send(b"\x1bl");
    browser.until(&[("Go to directory", "\x1b[H\r"), ("dev/", "/dev\r\x1b[B\r")]);
}

async fn trash_and_restore(
    fixture: &Fixture,
    observer: &Session,
    mut browser: Browser,
    source: &[u8],
    case: &'static str,
) {
    let original = oracle(fixture, "identity", case).await;
    assert_link(observer, source).await;
    browser.send(TRASH.as_bytes());
    browser.until(&[("1 file ·", "T"), ("sent to Trash", "")]);
    assert_absent(observer, source).await;
    let restored = oracle(fixture, "restore", case).await;
    assert_eq!(original, restored);
    assert_link(observer, source).await;
    assert_remote_bytes(observer, SENTINEL, b"outside sentinel\n").await;
    browser.send(b"q");
    browser.finish(&[]);
}

fn refuse_trash(mut browser: Browser) {
    browser.send(TRASH.as_bytes());
    browser.until(&[
        ("Trash unavailable for this selection", "\x1b[17~"),
        ("PERMANENT DELETE", ""),
        ("1 file ·", "\r"),
    ]);
    browser.send(b"q");
    browser.finish(&[]);
}

async fn assert_link(observer: &Session, path: &[u8]) {
    let attrs = observer.lstat_sftp(path).await.unwrap();
    assert_eq!(attrs.file_type(), FileType::Symlink);
    assert_eq!(
        observer.read_link_sftp(path).await.unwrap().as_bytes(),
        TARGET
    );
}

async fn has_home_store(observer: &Session) -> bool {
    match observer.lstat_sftp(HOME_TRASH.as_bytes()).await {
        Ok(attrs) => {
            assert_eq!(attrs.file_type(), FileType::Dir);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => panic!("cannot inspect home Trash: {error}"),
    }
}

async fn assert_unchanged_store(observer: &Session, home_store_exists: bool) {
    assert_eq!(has_home_store(observer).await, home_store_exists);
    let uid = observer
        .lstat_sftp(b"/home/tfm")
        .await
        .unwrap()
        .uid
        .unwrap();
    let volume = format!("/dev/shm/.Trash-{uid}");
    if home_store_exists {
        assert_empty_store(observer, HOME_TRASH).await;
    }
    assert_empty_store(observer, &volume).await;
    assert_absent(observer, format!("/dev/.Trash-{uid}").as_bytes()).await;
    assert_remote_bytes(observer, SENTINEL, b"outside sentinel\n").await;
}

async fn assert_empty_store(observer: &Session, store: &str) {
    for directory in ["files", "info"] {
        let path = format!("{store}/{directory}");
        let (_, mut entries) = observer.list_sftp(Some(path.as_bytes())).await.unwrap();
        assert!(entries.next().is_none(), "unexpected Trash entry in {path}");
    }
}

async fn oracle(fixture: &Fixture, action: &'static str, case: &'static str) -> String {
    let known = fixture.root.join("trash-known-hosts");
    super::write_hashed_host(
        &known,
        &format!("[{}]:{}", fixture.host, fixture.port),
        &fixture.host_key,
    );
    let destination = format!("{}@{}", fixture.user, fixture.host);
    let identity = fixture.root.join("client");
    let port = fixture.port.to_string();
    let command = format!("python3 /usr/local/lib/tfm-ssh/trash-oracle.py {action} {case}");
    let output = tokio::task::spawn_blocking(move || {
        Command::new("timeout")
            .args([
                "-k",
                "2s",
                "25s",
                "ssh",
                "-F",
                "/dev/null",
                "-o",
                "BatchMode=yes",
            ])
            .args(["-o", "IdentityAgent=none", "-o", "IdentitiesOnly=yes"])
            .args([
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
            ])
            .args(["-o", &format!("UserKnownHostsFile={}", known.display())])
            .args(["-p", &port, "-i"])
            .arg(identity)
            .args(["--", &destination, &command])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "restore oracle: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
