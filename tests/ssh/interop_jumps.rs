use super::*;

pub(crate) fn check_openssh_proxyjump() {
    let fixture = Fixture::from_env();
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    fs::create_dir(home.join(".ssh")).unwrap();
    fs::create_dir(home.join("other")).unwrap();
    fs::write(home.join("local-marker"), "").unwrap();
    fs::copy(fixture.root.join("client"), home.join("fixture-identity")).unwrap();
    configure(&fixture, home);
    let answer = format!(
        "{}\r",
        fs::read_to_string(fixture.root.join("fixture/password")).unwrap()
    );
    for (alias, hops) in [
        ("single\r", vec![("Password:", answer.as_str())]),
        (
            "multi\r",
            vec![
                ("SSH password authentication", answer.as_str()),
                ("Password:", answer.as_str()),
            ],
        ),
    ] {
        let mut steps = vec![("local-marker", "\x1bs"), ("Authentication", alias)];
        steps.extend(hops);
        steps.push(("suite", "q"));
        let output = drive_browsing(browsing_command(home), &steps);
        assert!(
            !output.contains(answer.trim()),
            "fixture answer appeared in plaintext"
        );
    }
}

fn configure(fixture: &Fixture, home: &Path) {
    let ssh = home.join(".ssh");
    for (name, file) in [
        ("entry", "jump-entry"),
        ("mfa", "jump-mfa"),
        ("target", "host"),
    ] {
        let key = load_public_key(fixture.root.join(format!("fixture/{file}.pub"))).unwrap();
        write_hashed_host(&ssh.join(format!("{name}-hosts")), name, &key);
    }
    let config = format!(
        "Host single\n ProxyJump single-mfa\nHost multi\n ProxyJump entry,multi-mfa\n\
         Host single multi\n HostName 127.0.0.1\n Port 2022\n HostKeyAlias target\n UserKnownHostsFile ~/.ssh/target-hosts\n\
         Host entry\n HostName {}\n Port 2024\n HostKeyAlias entry\n UserKnownHostsFile ~/.ssh/entry-hosts\n PreferredAuthentications password\n\
         Host single-mfa\n HostName {}\nHost multi-mfa\n HostName 127.0.0.1\n\
         Host single-mfa multi-mfa\n Port 2023\n HostKeyAlias mfa\n UserKnownHostsFile ~/.ssh/mfa-hosts\n\
         Host *\n User {}\n IdentityAgent none\n IdentityFile ~/fixture-identity\n StrictHostKeyChecking yes\n GlobalKnownHostsFile none\n",
        fixture.host, fixture.host, fixture.user,
    );
    fs::write(ssh.join("config"), config).unwrap();
}
