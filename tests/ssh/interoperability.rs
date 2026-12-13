//! Opt-in contract for independently provisioned SSH/SFTP servers.
use crate::terminal_observation::rendered_contains;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use portable_pty::CommandBuilder;
use russh::keys::{PublicKey, load_public_key};
use russh_sftp::{client::fs::ReadDir, protocol::FileType};
use terminal_file_manager::ssh::{Credentials, Session};

#[path = "../terminal_driver.rs"]
pub(super) mod terminal_driver;

#[path = "interop_jumps.rs"]
pub(super) mod jumps;
#[path = "interop_mutations.rs"]
mod mutations;
#[path = "interop_primitives.rs"]
mod primitives;
#[path = "interop_transfers.rs"]
mod transfers;
#[path = "interop_trash.rs"]
mod trash;

struct Fixture {
    root: PathBuf,
    host: String,
    port: u16,
    user: String,
    host_key: PublicKey,
}

impl Fixture {
    fn from_env() -> Self {
        let root = PathBuf::from(
            env::var_os("TFM_SSH_INTEROP_ROOT").expect("use a tests/fixtures/ssh launcher"),
        );
        Self {
            host: env::var("TFM_SSH_INTEROP_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            host_key: load_public_key(root.join("fixture/host.pub")).unwrap(),
            port: env::var("TFM_SSH_INTEROP_PORT").unwrap().parse().unwrap(),
            user: env::var("TFM_SSH_INTEROP_USER").unwrap_or_else(|_| "tfm".into()),
            root,
        }
    }

    async fn connect(&self, credentials: Credentials<'_>) -> io::Result<Session> {
        Session::connect(
            &self.host,
            self.port,
            &self.user,
            self.host_key.clone(),
            credentials,
        )
        .await
    }

    async fn key_login(&self) -> Session {
        self.connect(key(&self.root.join("client"), None))
            .await
            .unwrap()
    }
}

fn key<'a>(path: &'a Path, passphrase: Option<&'a str>) -> Credentials<'a> {
    Credentials::PrivateKey { path, passphrase }
}

#[tokio::test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn authentication() {
    let fixture = Fixture::from_env();
    let client = fixture.root.join("client");
    let encrypted = fixture.root.join("encrypted");
    let passphrase = env::var("TFM_SSH_INTEROP_PASSPHRASE").unwrap();
    let mut credentials = vec![key(&client, None), key(&encrypted, Some(&passphrase))];
    if enabled("AGENT") {
        credentials.push(Credentials::Agent);
    }
    let password = enabled("PASSWORD")
        .then(|| fs::read_to_string(fixture.root.join("fixture/password")).unwrap());
    verify_password_rejection(&fixture, password.is_some()).await;
    credentials.extend(password.as_deref().map(Credentials::Password));
    for credentials in credentials {
        fixture
            .connect(credentials)
            .await
            .unwrap()
            .disconnect()
            .await
            .unwrap();
    }
    assert_error(
        fixture
            .connect(key(&fixture.root.join("wrong"), None))
            .await,
        "private-key authentication with a wrong key",
        "rejected",
    );
}

async fn verify_password_rejection(fixture: &Fixture, enabled: bool) {
    let operation = if enabled {
        "password authentication with a wrong password"
    } else {
        "password authentication against the key-only native fixture"
    };
    assert_error(
        fixture.connect(Credentials::Password("wrong")).await,
        operation,
        "rejected",
    );
}

fn enabled(capability: &str) -> bool {
    let enabled = env::var(format!("TFM_SSH_INTEROP_{capability}")).as_deref() != Ok("0");
    if !enabled {
        println!("Optional interoperability assertions disabled by fixture: {capability}");
    }
    enabled
}

#[tokio::test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn host_identity() {
    let fixture = Fixture::from_env();
    let wrong = load_public_key(fixture.root.join("wrong.pub")).unwrap();
    let result = Session::connect(
        &fixture.host,
        fixture.port,
        &fixture.user,
        wrong,
        key(&fixture.root.join("client"), None),
    )
    .await;
    assert_error(
        result,
        "connection with a wrong host key",
        "host key mismatch",
    );
}

fn assert_error<T>(result: io::Result<T>, operation: &str, message: &str) -> io::Error {
    let Err(error) = result else {
        panic!("{operation} unexpectedly succeeded; expected {message:?}");
    };
    assert!(
        error.to_string().contains(message),
        "{operation}: expected {message:?}, got {error}"
    );
    error
}

#[tokio::test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn listings() {
    let fixture = Fixture::from_env();
    let ssh = fixture.key_login().await;
    let (home, initial) = ssh.list_sftp(None).await.unwrap();
    assert!(home.as_bytes().starts_with(b"/"));
    assert!(
        initial
            .into_iter()
            .any(|row| row.file_name().as_bytes() == b"suite")
    );

    let (_, entries) = ssh.list_sftp(Some(b"suite")).await.unwrap();
    listing_metadata(entries);
    let (_, link) = ssh.list_sftp(Some(b"suite/linked-dir")).await.unwrap();
    assert!(
        link.into_iter()
            .any(|row| row.file_name().as_bytes() == b"child-marker")
    );
    let (_, mut empty) = ssh.list_sftp(Some(b"suite/empty")).await.unwrap();
    assert!(empty.next().is_none());

    let restricted_port = env::var_os("TFM_SSH_INTEROP_RESTRICTED_PORT").map(|port| {
        port.to_str()
            .unwrap()
            .parse()
            .expect("invalid restricted fixture port")
    });
    if restricted_port.is_none() {
        assert_error(
            ssh.list_sftp(Some(b"suite/denied")).await,
            "listing \"suite/denied\"",
            "Permission denied",
        );
    }
    assert_error(
        ssh.list_sftp(Some(b"suite/nonexistent")).await,
        "listing \"suite/nonexistent\"",
        "No such file",
    );
    let (_, again) = ssh.list_sftp(Some(b"suite")).await.unwrap();
    assert!(
        again
            .into_iter()
            .any(|row| row.file_name().as_bytes() == b"plain-file")
    );
    ssh.disconnect().await.unwrap();

    if let Some(port) = restricted_port {
        assert_opendir_denied(Fixture { port, ..fixture }).await;
    }
}

async fn assert_opendir_denied(fixture: Fixture) {
    let ssh = fixture.key_login().await;
    let error = assert_error(
        ssh.list_sftp(Some(b"suite/empty")).await,
        "listing \"suite/empty\" on the endpoint that denies opendir",
        "Permission denied",
    );
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    ssh.disconnect().await.unwrap();
}

fn listing_metadata(entries: ReadDir) {
    let entries: Vec<_> = entries.collect();
    let row = |name: &[u8]| {
        entries
            .iter()
            .find(|entry| entry.file_name().as_bytes() == name)
            .unwrap_or_else(|| panic!("missing remote entry {name:?}"))
    };
    let plain = row(b"plain-file");
    let attrs = plain.metadata();
    assert_eq!(plain.file_type(), FileType::File);
    assert_eq!(attrs.size, Some(8));
    if enabled("POSIX_MODE") {
        assert_eq!(attrs.permissions.unwrap() & 0o777, 0o640);
    }
    assert_eq!(attrs.mtime, Some(1_700_000_000));
    assert!(attrs.atime.is_some());
    assert!(attrs.uid.is_some() && attrs.gid.is_some());

    let (name, path) = if enabled("RAW_NAME") {
        (b"byte-\xff".as_slice(), b"suite/byte-\xff".as_slice())
    } else {
        ("byte-界".as_bytes(), "suite/byte-界".as_bytes())
    };
    assert_eq!(row(name).path().as_bytes(), path);
    for link in [b"linked-dir".as_slice(), b"linked-file", b"broken-link"] {
        assert_eq!(row(link).file_type(), FileType::Symlink);
    }
    if env::var("TFM_SSH_INTEROP_MISSING_METADATA").is_ok_and(|value| value == "1") {
        let attrs = row(b"missing-metadata").metadata();
        assert_eq!(attrs.size, None);
        assert_eq!(
            (attrs.uid, attrs.gid, attrs.atime, attrs.mtime),
            (None, None, None, None)
        );
    }
}

#[test]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
fn browsing() {
    let fixture = Fixture::from_env();
    let browser_home = browsing_home(&fixture);
    let home = browser_home.path();
    let ssh = home.join(".ssh");
    let endpoint = format!("{}@{}:{}", fixture.user, fixture.host, fixture.port);
    let form = format!("{endpoint}\t\x1b[C\t~/.ssh/fixture-identity\r");
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", form.as_str()),
        ("Verify SSH host", "\x1b[D\r"),
        ("suite/", "\x1bs"),
        ("SFTP v3", "\r\x1b[B\r"),
        ("plain-file", "\x1b[B\r"),
        ("child-marker", "\u{7f}"),
        ("plain-file", "\t\x1bs"),
        ("Authentication", form.as_str()),
        ("suite/", "\x1bs"),
        (&format!("Connected to {endpoint}"), "\t\t\r"),
        ("other-local", "\t\x1bs"),
        (&format!("Connected to {endpoint}"), "\t\t\r"),
        ("local-marker", "q"),
    ];
    let output = drive_browsing(browsing_command(home), &steps);
    assert!(rendered_contains(&output, "SSH files"));
    assert!(rendered_contains(&output, "local-marker"));
    assert!(rendered_contains(&output, "other-local"));
    let history = home.join("config/tfm/ssh-history");
    assert_eq!(
        fs::read_to_string(&history).unwrap(),
        format!("{endpoint}\n")
    );
    let known = ssh.join("known_hosts");
    let identity = format!("[{}]:{}", fixture.host, fixture.port);
    assert!(fs::read_to_string(&known).unwrap().contains(&identity));
    hashed_and_changed_browsing(&fixture, home, &known, &endpoint, &identity, &form);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an independently provisioned server; use a tests/fixtures/ssh launcher"]
async fn recovery() {
    use crate::proxy::{Browser, Proxy, Route};

    let fixture = Fixture::from_env();
    let proxy = Proxy::start(fixture.host.clone(), fixture.port).await;
    let browser_home = browsing_home(&fixture);
    let home = browser_home.path();
    write_hashed_host(
        &home.join(".ssh/known_hosts"),
        &format!("[127.0.0.1]:{}", proxy.port),
        &fixture.host_key,
    );
    let endpoint = format!("{}@127.0.0.1:{}", fixture.user, proxy.port);
    let form = format!("{endpoint}\t\x1b[C\t~/.ssh/fixture-identity\r");
    let (command, restored) = interop_terminal(browsing_command(home));
    let mut browser = Browser::new(command, restored);
    browser.until(&[
        ("local-marker", "\x1bs"),
        ("Authentication", &form),
        ("suite/", "\x1b[B\r"),
        ("plain-file", "\t\x1bs"),
        ("Authentication", &form),
        ("suite/", ""),
    ]);
    assert_eq!(proxy.attempts(), 1);
    proxy.change(Route::Relay);
    browser.finish(&[
        ("SSH connection restored", "\x1b[B\r"),
        ("plain-file", "\x1b[B\r"),
        ("child-marker", "q"),
    ]);
    assert_eq!(proxy.attempts(), 2);
}

fn browsing_home(fixture: &Fixture) -> tempfile::TempDir {
    // The Docker client is reused across rows. Give each server fresh host-trust state.
    let browser_home = tempfile::tempdir_in(&fixture.root).unwrap();
    let home = browser_home.path();
    fs::write(home.join("local-marker"), "").unwrap();
    fs::create_dir(home.join("other")).unwrap();
    fs::write(home.join("other/other-local"), "").unwrap();
    let ssh = home.join(".ssh");
    fs::create_dir(&ssh).unwrap();
    fs::copy(fixture.root.join("client"), ssh.join("fixture-identity")).unwrap();
    browser_home
}

fn hashed_and_changed_browsing(
    fixture: &Fixture,
    home: &Path,
    known: &Path,
    endpoint: &str,
    identity: &str,
    form: &str,
) {
    write_hashed_host(known, identity, &fixture.host_key);
    let recent = format!("{}\r", fixture.host);
    let search = picker_search(fixture, home);
    // ConPTY decodes F3 and F4 as SS3 R/S rather than CSI 13~/14~.
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", "\x1bOR"),
        ("SSH hosts", recent.as_str()),
        (endpoint, "\t\x1b[C\x1bOS"),
        ("Search:", search),
        ("suite/", "\t\x1bs"),
        ("Authentication", form),
        ("suite/", "\x1bs"),
        ("SSH connection", "\x1b[D\r"),
        ("other-local", "\t\x1b[B\r"),
        ("plain-file", "q"),
    ];
    let output = drive_browsing(browsing_command(home), &steps);
    assert!(
        !rendered_contains(&output, "Verify SSH host"),
        "hashed host prompted for trust"
    );
    rejected_endpoint(fixture, home, known, endpoint, identity, form);
}

fn rejected_endpoint(
    fixture: &Fixture,
    home: &Path,
    known: &Path,
    endpoint: &str,
    identity: &str,
    form: &str,
) {
    let wrong = load_public_key(fixture.root.join("wrong.pub")).unwrap();
    write_hashed_host(known, identity, &wrong);
    let rejected_form = format!("other-{}", form);
    let steps = [
        ("local-marker", "\x1bs"),
        ("Authentication", rejected_form.as_str()),
        ("SSH host key changed", "\x1b"),
        ("local-marker", "q"),
    ];
    let output = drive_browsing(browsing_command(home), &steps);
    assert!(
        !rendered_contains(&output, "Verify SSH host"),
        "changed host prompted for trust"
    );
    assert!(
        !rendered_contains(&output, "SSH files"),
        "changed host installed a pane"
    );
    assert_eq!(
        fs::read_to_string(home.join("config/tfm/ssh-history")).unwrap(),
        format!("{endpoint}\n"),
    );
}

fn picker_search(fixture: &Fixture, home: &Path) -> &'static str {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(fixture.root.join("client"), home.join(".ssh/linked-key"))
            .unwrap();
        "linked\r\r"
    }
    #[cfg(not(unix))]
    {
        let _ = (fixture, home);
        "identity\r\r"
    }
}

pub(super) fn write_hashed_host(path: &Path, identity: &str, key: &PublicKey) {
    use russh::keys::ssh_key::encoding::base64::{Base64, Encoding};
    let salt = [7; 20];
    let hmac = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    let hash = ring::hmac::sign(&hmac, identity.as_bytes());
    fs::write(
        path,
        format!(
            "|1|{}|{} {}\n",
            Base64::encode_string(&salt),
            Base64::encode_string(hash.as_ref()),
            key.to_openssh().unwrap(),
        ),
    )
    .unwrap();
}

pub(super) fn browsing_command(home: &Path) -> CommandBuilder {
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
    command.cwd(home);
    command.arg(home);
    command.arg(home.join("other"));
    command.env("HOME", home);
    command.env("USERPROFILE", home);
    command.env("APPDATA", home.join("config"));
    command.env("LOCALAPPDATA", home.join("data"));
    command.env("XDG_CONFIG_HOME", home.join("config"));
    command.env("XDG_DATA_HOME", home.join("data"));
    command.env("XDG_CACHE_HOME", home.join("cache"));
    command.env("GIT_CONFIG_GLOBAL", home.join("gitconfig"));
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("TERM", "xterm-256color");
    command.env("NO_COLOR", "1");
    command.env_remove("VTE_VERSION");
    command
}

fn drive_browsing(command: CommandBuilder, steps: &[(&str, &str)]) -> String {
    let (command, restoration) = interop_terminal(command);
    let output = terminal_driver::drive_with_restoration(command, steps, false, restoration);
    if cfg!(windows) {
        println!(
            "ConPTY forwarded CSI ?1049l: {}; native console read-back passed",
            output.contains("\x1b[?1049l")
        );
    }
    output
}

fn interop_terminal(mut command: CommandBuilder) -> (CommandBuilder, &'static [u8]) {
    if let Some(program) = env::var_os("TFM_SSH_INTEROP_CLIENT") {
        command.get_argv_mut()[0] = program;
    }
    if cfg!(windows) {
        let probe = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ssh/verify-console-restoration.ps1");
        let mut wrapper = CommandBuilder::new("pwsh.exe");
        wrapper.args(["-NoProfile", "-File"]);
        wrapper.arg(probe);
        command
            .get_argv_mut()
            .splice(0..0, wrapper.get_argv().clone());
        (command, b"TFM-CONSOLE-RESTORATION-PASSED")
    } else {
        (command, b"\x1b[?1049l")
    }
}

pub(super) fn check_openssh_mfa() {
    let fixture = Fixture::from_env();
    let mfa_key = load_public_key(fixture.root.join("fixture/jump-mfa.pub")).unwrap();
    let local = tempfile::tempdir().unwrap();
    let home = local.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::create_dir(home.join("other")).unwrap();
    fs::write(home.join("local-marker"), "").unwrap();
    fs::copy(
        fixture.root.join("client"),
        home.join(".ssh/fixture-identity"),
    )
    .unwrap();
    write_hashed_host(
        &home.join(".ssh/known_hosts"),
        &format!("[{}]:{}", fixture.host, fixture.port),
        &mfa_key,
    );
    let endpoint = format!("{}@{}:{}", fixture.user, fixture.host, fixture.port);
    let password = fs::read_to_string(fixture.root.join("fixture/password")).unwrap();
    for request in [
        format!("{endpoint}\t\x1b[C\t~/.ssh/fixture-identity\r"),
        format!("{endpoint}\r"),
    ] {
        let output = drive_browsing(
            browsing_command(home),
            &[
                ("local-marker", "\x1bs"),
                ("Authentication", &request),
                ("Password:", &format!("{password}\r")),
                ("SSH files", "q"),
            ],
        );
        assert!(
            !output.contains(&password),
            "PAM response leaked in terminal output"
        );
    }
}
