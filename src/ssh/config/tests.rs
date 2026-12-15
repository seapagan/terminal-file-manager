use super::*;

mod compatibility;
mod discovery;
mod final_pass;
mod null_trust;
mod paths;
mod route_compatibility;
mod security;
mod symlink;
#[cfg(windows)]
mod windows;

use std::fs;

fn write_config(path: impl AsRef<std::path::Path>, text: impl AsRef<[u8]>) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(path)?, text.as_ref())
}

fn fixture(body: &str) -> (tempfile::TempDir, Config) {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".ssh")).unwrap();
    write_config(root.path().join(".ssh/config"), body).unwrap();
    let config = Config {
        home: root.path().into(),
        cwd: root.path().into(),
        system: None,
        vendor: None,
        local_user: "local".into(),
        allow_group_writable_config: false,
    };
    (root, config)
}

#[test]
fn includes_aliases_and_preserves_first_values_in_glob_order() {
    let (root, config) = fixture(
        "Include conf.d/*.conf\nHost lab !skip\n Hostname %h.example.org\n Port 2222\n User local-override\n IdentityFile ~/.ssh/%n\nHost *\n Port 99\n",
    );
    let dirs = root.path().join(".ssh/conf.d");
    fs::create_dir(&dirs).unwrap();
    write_config(
        dirs.join("20.conf"),
        "Host lab\n User second\n IdentityFile second\n",
    )
    .unwrap();
    write_config(
        dirs.join("10.conf"),
        "Host lab\n User first\n IdentityFile \"first key\" # comment\n",
    )
    .unwrap();
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(config.aliases().unwrap().aliases, ["lab"]);
    assert_eq!(direct.endpoint.to_string(), "first@lab.example.org:2222");
    assert_eq!(
        direct.identities.as_deref().unwrap(),
        [
            root.path().join("first key"),
            root.path().join("second"),
            root.path().join(".ssh/lab")
        ]
    );
}

#[test]
fn include_globs_require_a_literal_leading_dot_in_every_component() {
    let (root, config) = fixture("Include conf.d/?*/*.conf conf.d/.hidden/.*.conf\n");
    let base = root.path().join(".ssh/conf.d");
    for directory in ["visible", ".hidden"] {
        fs::create_dir_all(base.join(directory)).unwrap();
    }
    for (path, host, destination) in [
        (".hidden/00.conf", "lab", "wrong-directory"),
        ("visible/.disabled.conf", "leaf", "wrong-file"),
        ("visible/10.conf", "lab", "visible"),
        ("visible/20.conf", "leaf", "visible"),
        (".hidden/.enabled.conf", "explicit", "hidden"),
    ] {
        write_config(
            base.join(path),
            format!("Host {host}\n HostName {destination}\n"),
        )
        .unwrap();
    }
    for (alias, destination) in [
        ("lab", "visible"),
        ("leaf", "visible"),
        ("explicit", "hidden"),
    ] {
        let route = config.resolve_route(alias, &Auth::Agent).unwrap();
        assert_eq!(route.destination.endpoint.host, destination);
    }
}

#[test]
fn rejects_active_routes_and_authentication_requirements() {
    for (value, message) in [
        ("ProxyJump \"none\"", "proxyjump"),
        ("ProxyCommand \"none\"", "proxycommand"),
        ("ProxyCommand echo ignored", "proxycommand"),
        ("RemoteCommand \"none\"", "remotecommand"),
        ("RemoteCommand none # comment", "remotecommand"),
        ("StrictHostKeyChecking no", "stricthostkeychecking"),
        ("PreferredAuthentications keyboard-interactive", "disabled"),
        ("PubkeyAuthentication no", "disabled"),
        ("Match exec \"never execute\"", "Match"),
        ("KexAlgorithms rsa-sha1", "KexAlgorithms"),
        ("HostKeyAlias @lab", "HostKeyAlias"),
        ("HostName other@lab", "HostName"),
        ("Include ~other/config", "Include path"),
        ("User", "needs a value"),
        (
            "IdentityFile none\nIdentityFile key",
            "only 'none' or paths",
        ),
        ("IdentityFile ~another/key", "filename expansion"),
        (
            "UserKnownHostsFile known-%C",
            "Unsupported SSH expansion token",
        ),
        ("Ciphers -aes*,,", "Empty SSH algorithm pattern"),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{value}\n"));
        let error = config.resolve_route("lab", &Auth::Agent).err().unwrap();
        assert!(error.to_string().contains(message), "{value}: {error}");
    }
}

#[test]
fn inactive_routing_and_lower_priority_routing_do_not_block_direct_hosts() {
    let (_root, config) =
        fixture("Host !lab *\nProxyJump unused\nHost lab\nProxyCommand none\nProxyJump ignored\n");
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.to_string(), "local@lab:22");
    assert!(config.resolve_route("missing", &Auth::Agent).is_err());
}

#[test]
fn proxy_jump_none_does_not_hide_an_effective_proxy_command() {
    let (_root, config) =
        fixture("Host lab\nProxyJump none\nProxyJump ignored\nProxyCommand echo configured\n");
    let error = config.resolve_route("lab", &Auth::Agent).err().unwrap();
    assert!(error.to_string().contains("proxycommand"));
}

#[test]
fn a_selected_multi_hop_route_suppresses_its_later_hops_nested_routing() {
    let (_root, config) =
        fixture("Host lab\nProxyJump first,second\nHost second\nProxyCommand echo nested\n");
    let route = config.resolve_route("lab", &Auth::Agent).unwrap();
    assert_eq!(route.jumps.len(), 2);
    assert_eq!(route.jumps[1].endpoint.host, "second");
}

#[test]
fn discovery_excludes_aliases_from_unreachable_conditional_includes() {
    let (root, config) = fixture("Host trigger\n Include conditional\nHost !excluded excluded\n");
    write_config(
        root.path().join(".ssh/conditional"),
        "Host hidden\nHostName other.example\nHost trigger\nHostName included.example\n",
    )
    .unwrap();
    assert_eq!(config.aliases().unwrap().aliases, ["trigger"]);
    assert!(config.resolve_route("hidden", &Auth::Agent).is_err());
    assert_eq!(
        config
            .resolve_route("trigger", &Auth::Agent)
            .unwrap()
            .destination
            .endpoint
            .host,
        "included.example",
    );
}

#[test]
fn include_tokens_use_values_at_the_directive() {
    let (root, config) =
        fixture("Host lab\n Include %d/.ssh/%u-%p-%%.conf\n Port 2222\n Include %n-%p.conf\n");
    write_config(
        root.path().join(".ssh/local-22-%.conf"),
        "HostName included.example\n",
    )
    .unwrap();
    write_config(
        root.path().join(".ssh/lab-2222.conf"),
        "StrictHostKeyChecking yes\n",
    )
    .unwrap();
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.to_string(), "local@included.example:2222");
    assert!(direct.require_known);
    assert_eq!(config.aliases().unwrap().aliases, ["lab"]);
}

#[test]
fn refuses_unsupported_include_tokens() {
    for token in ["%Q", "%", "${DO_NOT_EXPAND}"] {
        let (_root, config) = fixture(&format!("Host lab\nInclude {token}\n"));
        let error = config.resolve_route("lab", &Auth::Agent).err().unwrap();
        assert!(error.to_string().contains("Include"), "{token}: {error}");
    }
}

#[test]
fn refuses_include_cycles() {
    let (_root, config) = fixture("Include config\n");
    assert!(config.aliases().unwrap_err().to_string().contains("cycle"));
}

#[test]
fn resolves_literal_trust_identity_and_paths_for_nondefault_port() {
    let (root, config) = fixture(
        "Host lab\n Hostname ::1\n Port 2222\n HostKeyAlias lab-key\n UserKnownHostsFile ~/.ssh/%k-%p extra\n GlobalKnownHostsFile /global\n IdentityFile none\n IdentitiesOnly yes\n StrictHostKeyChecking yes\n HashKnownHosts yes\n",
    );
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.to_string(), "local@[::1]:2222");
    assert_eq!(direct.trust_name, "lab-key");
    assert!(direct.agent && direct.identities_only);
    assert!(direct.require_known);
    assert!(direct.identities.as_deref().unwrap().is_empty());
    let key = russh::keys::PrivateKey::from(
        russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[6; 32]),
    );
    direct
        .files
        .confirm("lab-key", key.public_key(), true)
        .unwrap();
    let key_file = fs::read_to_string(root.path().join(".ssh/lab-key-2222")).unwrap();
    assert!(key_file.trim().starts_with("|1|"));
    assert!(!root.path().join("extra").exists());
}

#[test]
fn duplicates_supported_fields_and_reports_omitted_routing_and_trust() {
    let (root, config) = fixture(
        "Host lab\n Hostname actual\n User someone\n Port 2200\n IdentityFile ~/.ssh/key\n IdentityFile other\n ProxyJump internal\n HostKeyAlias lab-key\n UserKnownHostsFile custom\n",
    );
    let Draft {
        profile: draft,
        warning: notice,
    } = config.duplicate("lab").unwrap();
    let notice = notice.unwrap();
    assert_eq!(draft.endpoint, "someone@actual:2200");
    assert_eq!(
        std::path::Path::new(draft.identity_file.as_deref().unwrap()),
        root.path().join(".ssh/key")
    );
    assert_eq!(draft.authentication, super::super::dialog::Method::Key);
    for setting in [
        "additional identity files",
        "proxyjump",
        "hostkeyalias",
        "userknownhostsfile",
    ] {
        assert!(notice.contains(setting), "{setting}: {notice}");
    }
    assert_eq!(
        config
            .resolve_route("lab", &Auth::Agent)
            .unwrap()
            .jumps
            .len(),
        1
    );
}

#[test]
fn retains_first_transport_preferences_across_matching_sections() {
    let (_root, config) = fixture(
        "# Client policy\nHost=lab\n MACs ^hmac-sha2-256\nMatch AlL\n MACs hmac-sha2-512\n StrictHostKeyChecking yes\n",
    );
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert!(direct.require_known);
    assert_eq!(direct.preferred.mac[0], russh::mac::HMAC_SHA256);
    assert_eq!(
        direct.preferred.mac.len(),
        russh::Preferred::DEFAULT.mac.len()
    );
}

#[test]
fn duplicating_harmless_settings_and_a_representable_identity_only_warns_about_fallback() {
    let (_root, config) = fixture(
        "Host lab\nHostName target\nIdentityFile ~/.ssh/key\nSendEnv LANG\nGSSAPIAuthentication yes\nServerAliveInterval 20\nProxyJump none\nForwardAgent no\nStrictHostKeyChecking ask\nHostKeyAlias target\nHashKnownHosts no\nUserKnownHostsFile ~/.ssh/known_hosts ~/.ssh/known_hosts2\n",
    );
    let Draft {
        profile: draft,
        warning: notice,
    } = config.duplicate("lab").unwrap();
    assert_eq!(draft.endpoint, "local@target:22");
    assert!(draft.identity_file.is_some());
    assert_eq!(
        notice.as_deref(),
        Some("Omitted OpenSSH settings: authentication fallback.")
    );
}

#[test]
fn duplicate_warns_for_effective_security_and_algorithm_changes_only() {
    let (_root, config) = fixture(
        "Host lab\nSendEnv LANG\nProxyJump none\nProxyCommand ignored\nIdentityAgent none\nIdentitiesOnly no\nCiphers ^chacha20-poly1305@openssh.com\nMACs ^hmac-sha2-256\nStrictHostKeyChecking yes\n",
    );
    let notice = config.duplicate("lab").unwrap().warning;
    assert_eq!(
        notice.as_deref(),
        Some(
            "Omitted OpenSSH settings: authentication fallback, identityagent, macs, proxycommand, stricthostkeychecking."
        )
    );
}

#[test]
fn interactive_policy_honours_first_setting_and_preferred_methods() {
    let (_root, config) = fixture(
        "Host lab\n ChallengeResponseAuthentication no\n KbdInteractiveAuthentication yes\n",
    );
    assert!(config.resolve_route("lab", &Auth::Agent).is_ok());
    assert!(config.resolve_route("lab", &Auth::Interactive).is_err());
    let (_root, config) = fixture("Host lab\n PreferredAuthentications keyboard-interactive\n");
    assert!(config.resolve_route("lab", &Auth::Agent).is_err());
    assert!(config.resolve_route("lab", &Auth::Interactive).is_ok());
    let (_root, config) = fixture("Host lab\n KbdInteractiveAuthentication invalid\n");
    assert!(config.resolve_route("lab", &Auth::Agent).is_err());
}

#[test]
fn resolves_jump_overrides_and_each_hosts_settings_in_route_order() {
    let (root, config) = fixture(
        "Host lab\n ProxyJump first,override@second:2022\n User destination\n\
         Host first\n HostName gateway.example\n User gateway\n HostKeyAlias first-key\n\
         Host second\n HostName middle.example\n User ignored\n Port 2200\n IdentityFile ~/.ssh/%r-%p\n",
    );
    let route = config.resolve_route("lab", &Auth::Automatic).unwrap();
    assert_eq!(route.destination.endpoint.to_string(), "destination@lab:22");
    assert_eq!(route.jumps.len(), 2);
    assert_eq!(
        route.jumps[0].endpoint.to_string(),
        "gateway@gateway.example:22"
    );
    assert_eq!(route.jumps[0].trust_name, "first-key");
    let second = &route.jumps[1];
    assert_eq!(second.endpoint.to_string(), "override@middle.example:2022");
    assert_eq!(
        second.identities.as_deref().unwrap(),
        [root.path().join(".ssh/override-2022")]
    );
}

#[test]
fn rejects_proxyjump_cycles_and_overlong_routes() {
    for (settings, expected) in [
        ("ProxyJump alias\nHost alias\n ProxyJump lab", "cycle"),
        ("ProxyJump alias\nHost alias\n HostName lab", "cycle"),
        ("ProxyJump a,b,c,d,e,f,g,h,i", "eight"),
        ("ProxyJump first,,second", "hop"),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{settings}\n"));
        let error = config.resolve_route("lab", &Auth::Automatic).err().unwrap();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn bracketed_ipv6_hops_reject_suffixes_except_valid_ports() {
    for (hop, port) in [("[::1]", 22), ("other@[::1]:2022", 2022)] {
        let (_root, config) = fixture(&format!("Host lab\nProxyJump {hop}\n"));
        let route = config.resolve_route("lab", &Auth::Automatic).unwrap();
        assert_eq!(route.jumps[0].endpoint.host, "::1");
        assert_eq!(route.jumps[0].endpoint.port, port);
    }
    for hop in ["[::1]typo", "[::1]22", "[::1]:", "[::1]:0", "[::1]:65536"] {
        let (_root, config) = fixture(&format!("Host lab\nProxyJump {hop}\n"));
        assert!(
            config.resolve_route("lab", &Auth::Automatic).is_err(),
            "{hop}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_world_writable_config_and_include_targets() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (root, config) = fixture("Include linked\n");
    let ssh = root.path().join(".ssh");
    let target = root.path().join("trusted.conf");
    write_config(&target, "Host isolated\n HostName example.net\n").unwrap();
    symlink(&target, ssh.join("linked")).unwrap();
    assert_eq!(config.aliases().unwrap().aliases, ["isolated"]);

    for (path, mode) in [(ssh.join("config"), 0o666), (target, 0o646)] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        let error = config
            .resolve_route("isolated", &Auth::Agent)
            .err()
            .unwrap();
        assert!(error.to_string().contains("write permissions"), "{error}");
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn rejects_system_config_owned_by_an_unprivileged_user() {
    if nix::unistd::getuid().is_root() {
        // The owner predicate separately covers the root-run case.
        return;
    }
    let (root, mut config) = fixture("Host isolated\n");
    let system = root.path().join("system");
    fs::create_dir(&system).unwrap();
    write_config(
        system.join("ssh_config"),
        "Host isolated\n HostName example.net\n",
    )
    .unwrap();
    config.system = Some(system);
    let error = config
        .resolve_route("isolated", &Auth::Agent)
        .err()
        .unwrap();
    assert!(error.to_string().contains("owner"), "{error}");
}

#[test]
fn discovery_rechecks_aliases_from_token_expanded_includes() {
    let (root, config) = fixture("Host *\n Port 2222\n Include conf.d/%p.conf by-name/%n.conf\n");
    let ssh = root.path().join(".ssh");
    fs::create_dir_all(ssh.join("conf.d")).unwrap();
    fs::create_dir(ssh.join("by-name")).unwrap();
    write_config(
        ssh.join("conf.d/22.conf"),
        "Host wrong-port\n HostName wrong.invalid\n",
    )
    .unwrap();
    write_config(
        ssh.join("conf.d/2222.conf"),
        "Host service\n HostName chosen.invalid\n",
    )
    .unwrap();
    write_config(
        ssh.join("by-name/named.conf"),
        "Host named wrong-name\n HostName named.invalid\n",
    )
    .unwrap();
    write_config(
        ssh.join("by-name/.hidden.conf"),
        "Host .hidden\n HostName hidden.invalid\n",
    )
    .unwrap();
    assert_eq!(
        config.aliases().unwrap().aliases,
        [".hidden", "named", "service"]
    );
    for (alias, host) in [
        (".hidden", "hidden.invalid"),
        ("named", "named.invalid"),
        ("service", "chosen.invalid"),
    ] {
        let resolved = config.resolve_route(alias, &Auth::Automatic).unwrap();
        assert_eq!(
            (
                resolved.destination.endpoint.host.as_str(),
                resolved.destination.endpoint.port
            ),
            (host, 2222)
        );
    }
}

#[cfg(unix)]
#[test]
fn config_resolution_discovery_and_duplication_refuse_a_link_to_a_fifo() {
    use nix::{sys::stat::Mode, unistd::mkfifo};
    use std::os::unix::fs::symlink;

    let (root, config) = fixture("Host service\n Include unsafe.conf\n");
    let fifo = root.path().join("pipe");
    mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
    symlink(fifo, root.path().join(".ssh/unsafe.conf")).unwrap();
    for error in [
        config.resolve_route("service", &Auth::Automatic).err(),
        config.aliases().err(),
        config.duplicate("service").err(),
    ] {
        let error = error.unwrap().to_string();
        assert!(
            error.contains("unsafe.conf") && error.contains("regular file"),
            "{error}"
        );
    }
}
