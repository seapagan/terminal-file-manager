use super::*;
use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
use std::fs;

fn key(seed: u8) -> PublicKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
        .public_key()
        .clone()
}

fn owned_files(root: &Path) -> Files {
    let user = root.join(".ssh/known_hosts");
    Files {
        paths: vec![user.clone(), root.join("global_known_hosts")],
        user: Some(user),
        hash: false,
    }
}

#[test]
fn rejects_oversized_trust_file_even_with_a_matching_key() {
    use std::io::Write;

    let root = tempfile::tempdir().unwrap();
    let known_hosts = root.path().join("known_hosts");
    let accepted = key(1);
    let mut file = fs::File::create(&known_hosts).unwrap();
    writeln!(file, "lab {}", accepted.to_openssh().unwrap()).unwrap();
    write!(file, "#").unwrap();
    file.set_len(16 * 1024 * 1024 + 1).unwrap();
    let files = Files::new(vec![known_hosts], vec![], false);
    let error = files.load("lab").err().unwrap();
    assert!(error.to_string().contains("16 MiB"), "{error}");
}

#[test]
fn recognizes_an_openssh_hash_and_keeps_ports_separate() {
    let line = "|1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|nuuC5vEqXlEZ/8BXQR7m619W6Ak= ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
    assert!(
        entry_for(line.as_bytes(), &identity("EXAMPLE.COM", 22))
            .unwrap()
            .is_some()
    );
    assert!(
        entry_for(line.as_bytes(), &identity("EXAMPLE.COM", 2222))
            .unwrap()
            .is_none()
    );
}

#[test]
fn uses_all_files_and_rejects_revocation_even_after_a_match() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    fs::create_dir(files.user.as_ref().unwrap().parent().unwrap()).unwrap();
    let accepted = key(1);
    let encoded = accepted.to_openssh().unwrap();
    fs::write(
        files.user.as_ref().unwrap(),
        format!("*.example.com,!skip.example.com\t{encoded}"),
    )
    .unwrap();
    assert_eq!(
        files.load("test.example.com").unwrap().verify(&accepted),
        Verdict::Known
    );
    assert_eq!(
        files.load("skip.example.com").unwrap().verify(&accepted),
        Verdict::Unknown
    );
    assert_eq!(
        files.load("test.example.com").unwrap().verify(&key(2)),
        Verdict::Changed
    );
    fs::write(
        &files.paths[1],
        format!("@revoked test.example.com {encoded}"),
    )
    .unwrap();
    assert_eq!(
        files.load("test.example.com").unwrap().verify(&accepted),
        Verdict::Revoked
    );
}

#[test]
fn remembers_only_after_consent_without_overwriting_or_replacing_existing_trust() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    let accepted = key(1);
    let host = "[test.example.com]:2222";
    files.confirm(host, &accepted, false).unwrap();
    assert!(!files.user.as_ref().unwrap().exists());
    files.confirm(host, &accepted, true).unwrap();
    assert_eq!(files.load(host).unwrap().verify(&accepted), Verdict::Known);
    let path = files.user.as_ref().unwrap();
    assert!(fs::read_to_string(path).unwrap().starts_with(host));
    files
        .confirm("another.example.com", &accepted, true)
        .unwrap();
    let contents = fs::read_to_string(path).unwrap();
    assert_eq!(contents.lines().count(), 2);
    assert!(
        contents
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("another.example.com ")
    );
    assert!(files.confirm(host, &key(2), true).is_err());
    assert_eq!(files.load(host).unwrap().verify(&accepted), Verdict::Known);
    assert!(!files.paths[1].exists());
}

#[test]
fn remembering_checks_the_projected_size_of_all_trust_sources_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    let path = files.user.as_ref().unwrap();
    fs::create_dir(path.parent().unwrap()).unwrap();
    let host = "new.example.com";
    let accepted = key(1);
    let original = b"# keep this line";
    let addition = format!("\n{host} {}\n", accepted.to_openssh().unwrap());
    let maximum_global = KNOWN_HOSTS_BYTES - original.len() - addition.len();
    let mut global = vec![b' '; maximum_global + 1];
    global[0] = b'#';
    fs::write(&files.paths[1], &global).unwrap();
    fs::write(path, original).unwrap();

    let error = files.confirm(host, &accepted, true).unwrap_err();
    assert!(error.to_string().contains("16 MiB"), "{error}");
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(fs::read(&files.paths[1]).unwrap(), global);

    fs::write(&files.paths[1], &global[..maximum_global]).unwrap();
    files.confirm(host, &accepted, true).unwrap();
    assert_eq!(
        fs::read(path).unwrap(),
        [original, addition.as_bytes()].concat()
    );
    assert_eq!(files.load(host).unwrap().verify(&accepted), Verdict::Known);
    files.confirm(host, &accepted, true).unwrap();
}

#[test]
fn appends_after_an_unterminated_line_and_refuses_shared_global_files() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    fs::create_dir(files.user.as_ref().unwrap().parent().unwrap()).unwrap();
    fs::write(files.user.as_ref().unwrap(), "# existing comment").unwrap();
    files.confirm("first.example.com", &key(1), true).unwrap();
    let before = fs::read_to_string(files.user.as_ref().unwrap()).unwrap();
    assert!(before.starts_with("# existing comment\nfirst.example.com "));
    fs::hard_link(files.user.as_ref().unwrap(), &files.paths[1]).unwrap();
    assert!(files.confirm("second.example.com", &key(2), true).is_err());
    assert_eq!(fs::read_to_string(&files.paths[1]).unwrap(), before);
}

#[test]
fn malformed_matching_key_is_reported_and_never_treated_as_unknown() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    fs::create_dir(files.user.as_ref().unwrap().parent().unwrap()).unwrap();
    let contents = "# comment\ntest.example.com ssh-ed25519 not-a-key\n";
    fs::write(files.user.as_ref().unwrap(), contents).unwrap();
    let error = files
        .confirm("test.example.com", &key(1), true)
        .unwrap_err();
    assert!(error.to_string().contains("line 2: invalid host key entry"));
    assert_eq!(
        fs::read_to_string(files.user.as_ref().unwrap()).unwrap(),
        contents
    );
}

#[test]
fn irrelevant_malformed_records_do_not_mask_matching_revocation() {
    let root = tempfile::tempdir().unwrap();
    let files = owned_files(root.path());
    let path = files.user.as_ref().unwrap();
    fs::create_dir(path.parent().unwrap()).unwrap();
    let trusted = key(1);
    let encoded = trusted.to_openssh().unwrap();
    let valid = format!(
        "@unexpected unrelated.example bad\ntest.example {encoded}\n@revoked test.example {encoded}\n"
    );
    fs::write(path, &valid).unwrap();
    assert_eq!(
        files.load("test.example").unwrap().verify(&trusted),
        Verdict::Revoked
    );
    for malformed in [
        "@unexpected test.example bad",
        "@revoked |1|broken bad",
        "@revoked |1|O33ESRMWPVkMYIwJ1Uw+n877jTo=|AA== bad",
        "@revoked |2|unsupported-format bad",
        "@revoked",
    ] {
        fs::write(path, format!("{valid}{malformed}\n")).unwrap();
        assert!(files.load("test.example").is_err(), "{malformed}");
    }
}

#[test]
fn trust_records_ignore_non_utf8_comments_and_unrelated_keys() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("known_hosts");
    let files = Files::new(vec![path.clone()], vec![], false);
    let trusted = key(1);
    let encoded = trusted.to_openssh().unwrap();
    let mut original = b"# \xff\nunrelated.example \xfe\n".to_vec();
    for (prefix, host) in [
        ("", "lab"),
        ("@revoked ", "revoked"),
        ("@cert-authority ", "ca"),
    ] {
        original.extend(format!("{prefix}{host}\t{encoded} comment ").as_bytes());
        original.extend(b"\xff\r\n");
    }
    fs::write(&path, &original).unwrap();
    for (host, verdict) in [
        ("lab", Verdict::Known),
        ("unlisted", Verdict::Unknown),
        ("revoked", Verdict::Revoked),
        ("ca", Verdict::CertificateAuthority),
    ] {
        assert_eq!(
            files.load(host).unwrap().verify(&trusted),
            verdict,
            "{host}"
        );
    }
    files.confirm("new", &trusted, true).unwrap();
    assert!(fs::read(&path).unwrap().starts_with(&original));
    assert_eq!(files.load("new").unwrap().verify(&trusted), Verdict::Known);
}

#[test]
fn non_utf8_in_security_fields_fails_closed() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("known_hosts");
    let files = Files::new(vec![path.clone()], vec![], false);
    for (line, diagnostic) in [
        (b"*\xff ssh-ed25519 key".as_slice(), "invalid host pattern"),
        (
            b"lab ssh-ed25519 key\xff".as_slice(),
            "invalid host key entry",
        ),
        (
            b"@revoked\xff lab ssh-ed25519 key".as_slice(),
            "invalid host key entry",
        ),
        (
            b"@cert-authority lab ssh-ed25519 key\xff".as_slice(),
            "invalid host key entry",
        ),
    ] {
        fs::write(&path, line).unwrap();
        let error = files.load("lab").err().unwrap();
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}

#[test]
fn first_null_user_source_disables_remembering_without_hiding_other_trust() {
    let root = tempfile::tempdir().unwrap();
    let ordinary = root.path().join("user/known_hosts");
    let global = root.path().join("system_known_hosts");
    let files = Files::new(
        vec![PathBuf::from("/dev/null"), ordinary.clone()],
        vec![global.clone()],
        false,
    );
    let trusted = key(1);
    files.confirm("new", &trusted, false).unwrap();
    let error = files.confirm("new", &trusted, true).unwrap_err();
    assert!(error.to_string().contains("choose Trust once"), "{error}");
    assert!(!ordinary.parent().unwrap().exists());
    let encoded = trusted.to_openssh().unwrap();
    fs::create_dir(ordinary.parent().unwrap()).unwrap();
    fs::write(&ordinary, format!("lab {encoded}\n")).unwrap();
    assert_eq!(files.load("lab").unwrap().verify(&trusted), Verdict::Known);
    files.confirm("lab", &trusted, true).unwrap();
    fs::write(&global, format!("@revoked lab {encoded}\n")).unwrap();
    let error = files.confirm("lab", &trusted, true).unwrap_err();
    assert!(error.to_string().contains("revoked"), "{error}");
    assert!(
        !ordinary
            .parent()
            .unwrap()
            .join("tfm-known-hosts.lock")
            .exists()
    );
}

#[test]
fn later_null_sources_leave_the_primary_writer_and_aggregate_trust_intact() {
    let root = tempfile::tempdir().unwrap();
    let user = root.path().join("known_hosts");
    let global = root.path().join("global_known_hosts");
    let null = PathBuf::from("/dev/null");
    let files = Files::new(
        vec![user.clone(), null.clone()],
        vec![null, global.clone()],
        false,
    );
    let trusted = key(1);
    let encoded = trusted.to_openssh().unwrap();
    fs::write(&global, format!("@revoked forbidden {encoded}\n")).unwrap();
    assert!(files.confirm("forbidden", &trusted, true).is_err());
    assert!(!user.exists());
    files.confirm("new", &trusted, true).unwrap();
    assert_eq!(
        fs::read_to_string(&user).unwrap(),
        format!("new {encoded}\n")
    );
    assert_eq!(files.load("new").unwrap().verify(&trusted), Verdict::Known);
}

#[cfg(unix)]
#[test]
fn null_trust_support_does_not_generalize_to_other_devices_or_names() {
    let root = tempfile::tempdir().unwrap();
    let ordinary = root.path().join("NUL");
    let trusted = key(1);
    fs::write(
        &ordinary,
        format!("lab {}\n", trusted.to_openssh().unwrap()),
    )
    .unwrap();
    let files = Files::new(vec![ordinary], vec![], false);
    assert_eq!(files.load("lab").unwrap().verify(&trusted), Verdict::Known);
    let unsuitable = Files::new(vec![PathBuf::from("/dev/zero")], vec![], false);
    assert!(unsuitable.load("lab").is_err());
}
