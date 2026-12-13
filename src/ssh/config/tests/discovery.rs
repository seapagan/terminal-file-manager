use super::*;

#[cfg(unix)]
#[test]
fn discovers_and_resolves_aliases_from_group_writable_configuration() {
    use std::os::unix::fs::PermissionsExt;

    let (root, config) = fixture("Include group.conf\n");
    let ssh = root.path().join(".ssh");
    let include = ssh.join("group.conf");
    write_config(&include, "Host isolated\n HostName example.net\n").unwrap();
    for path in [ssh.join("config"), include] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o664)).unwrap();
    }

    let discovery = config.aliases().unwrap();
    assert_eq!(discovery.aliases, ["isolated"]);
    assert!(discovery.skipped_includes.is_none());
    let route = config.resolve_route("isolated", &Auth::Agent).unwrap();
    assert_eq!(route.destination.endpoint.host, "example.net");
}

#[test]
fn discovery_keeps_valid_aliases_after_a_malformed_token_candidate() {
    let (root, config) = fixture("Include by-name/%n.conf\n");
    let includes = root.path().join(".ssh/by-name");
    fs::create_dir(&includes).unwrap();
    write_config(includes.join("broken.conf"), "Host broken\n User \"\n").unwrap();
    write_config(
        includes.join("service.conf"),
        "Host service\n HostName chosen.invalid\n",
    )
    .unwrap();
    assert_discovery_skips(&config, "broken.conf", "line 2: unclosed quote");
    let error = config
        .resolve_route("broken", &Auth::Automatic)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("broken.conf") && error.contains("unclosed quote"));
}

#[test]
fn discovery_keeps_valid_aliases_after_an_insecure_token_candidate() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let (root, config) = fixture("Include by-name/%n.conf\n");
    let includes = root.path().join(".ssh/by-name");
    fs::create_dir(&includes).unwrap();
    let insecure = includes.join("insecure.conf");
    write_config(&insecure, "Host insecure\n HostName unsafe.invalid\n").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&insecure, fs::Permissions::from_mode(0o666)).unwrap();
    #[cfg(windows)]
    windows::set_acl(&insecure, "FW", false);
    write_config(
        includes.join("service.conf"),
        "Host service\n HostName chosen.invalid\n",
    )
    .unwrap();
    assert_discovery_skips(&config, "insecure.conf", "write permissions");
    let error = config
        .resolve_route("insecure", &Auth::Automatic)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("insecure.conf") && error.contains("write permissions"));
}

fn assert_discovery_skips(config: &Config, path: &str, reason: &str) {
    let discovery = config.aliases().unwrap();
    assert_eq!(discovery.aliases, ["service"]);
    let (count, error) = discovery.skipped_includes.unwrap();
    assert_eq!(count, 1);
    let error = error.to_string();
    assert!(error.contains(path) && error.contains(reason), "{error}");
    assert_eq!(
        config
            .resolve_route("service", &Auth::Automatic)
            .unwrap()
            .destination
            .endpoint
            .host,
        "chosen.invalid"
    );
}

#[test]
fn failed_token_candidates_still_use_the_include_file_budget() {
    let (root, config) = fixture("Include by-name/%n.conf\n");
    let includes = root.path().join(".ssh/by-name");
    fs::create_dir(&includes).unwrap();
    for index in 0..64 {
        write_config(includes.join(format!("{index:02}.conf")), "User \"\n").unwrap();
    }
    let error = config.aliases().unwrap_err().to_string();
    assert!(
        error.contains("63.conf") && error.contains("file limit"),
        "{error}"
    );
}
