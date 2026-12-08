use super::*;

#[test]
fn open_ssh_hashes_in_identity_values_and_comments() {
    for (value, file) in [
        ("key#raw # comment with an unclosed \"", "key#raw"),
        ("\"#quoted\"", "#quoted"),
        ("'#single-quoted'", "#single-quoted"),
        (r"\#escaped", r"\#escaped"),
        (r"key\#escaped", r"key\#escaped"),
        ("\"key\\#quoted-escape\"", r"key\#quoted-escape"),
        (r"key\ with\ spaces#raw", "key with spaces#raw"),
        (
            "\"key\\ with\\ spaces#quoted\"",
            r"key\ with\ spaces#quoted",
        ),
        ("\"\"#after-empty-quote", "#after-empty-quote"),
    ] {
        let (root, config) = fixture(&format!("Host lab\nIdentityFile {value}\n"));
        let direct = config
            .resolve_route("lab", &Auth::Agent)
            .unwrap_or_else(|error| panic!("{value}: {error}"))
            .destination;
        assert_eq!(
            direct.identities.as_deref().unwrap(),
            [root.path().join(file)],
            "{value}"
        );
    }
}

#[test]
fn open_ssh_hashes_in_include_paths() {
    let (root, config) = fixture("Include keys/raw#tag \"#quoted\" # comment\nHost lab\n");
    let base = root.path().join(".ssh");
    fs::create_dir(base.join("keys")).unwrap();
    for (path, setting) in [
        ("keys/raw", "User truncated\n"),
        ("keys/raw#tag", "User included\n"),
        ("#quoted", "Port 2222\n"),
    ] {
        write_config(base.join(path), setting).unwrap();
    }
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.to_string(), "included@lab:2222");
}

#[cfg(unix)]
#[test]
fn open_ssh_escaped_hashes_in_include_paths() {
    for (value, user) in [
        (r"raw\#tag", "literal"),
        ("\"raw\\#tag\"", "literal"),
        (r"raw\\\#tag", "backslash"),
        (r"raw\\\\#tag", "backslash"),
        (r".raw\#tag*", "hidden"),
    ] {
        let (root, config) = fixture(&format!("Include {value} # comment\nHost lab\n"));
        let base = root.path().join(".ssh");
        for (file, user) in [
            ("raw#tag", "literal"),
            (r"raw\#tag", "backslash"),
            (".raw#tag.conf", "hidden"),
        ] {
            write_config(base.join(file), format!("User {user}\n")).unwrap();
        }
        let direct = config
            .resolve_route("lab", &Auth::Agent)
            .unwrap()
            .destination;
        assert_eq!(direct.endpoint.user, user, "{value}");
    }
}

#[cfg(windows)]
#[test]
fn windows_include_keeps_native_separator_before_hash() {
    let (root, config) = fixture("Include keys\\#tag\nHost lab\n");
    let keys = root.path().join(".ssh/keys");
    fs::create_dir(&keys).unwrap();
    write_config(keys.join("#tag"), "User included\n").unwrap();
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.user, "included");
}

#[test]
fn open_ssh_hashes_do_not_hide_invalid_arguments() {
    for (value, message) in [
        ("Port 2222#suffix", "Invalid HostName, User or Port"),
        ("IdentityFile key#suffix extra", "identityfile"),
        ("IdentityFile key#suffix \"\"", "identityfile"),
        ("IdentityFile # comment", "needs a value"),
        ("IdentityFile \"\" # comment", "Empty SSH filename"),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{value}\n"));
        let error = config.resolve_route("lab", &Auth::Agent).err().unwrap();
        assert!(error.to_string().contains(message), "{value}: {error}");
    }
}

#[test]
fn keeps_open_ssh_alias_case_through_selection_and_jump_resolution() {
    let (root, config) = fixture(
        "Host LAB\n User Upper\n ProxyJump Jump\n IdentityFile ~/.ssh/%n\n\
         Host lab\n User Lower\n\
         Host Jump !jump\n HostName gateway\n",
    );
    assert_eq!(config.aliases().unwrap().aliases, ["Jump", "LAB", "lab"]);
    let upper = config.resolve_route("LAB", &Auth::Agent).unwrap();
    assert_eq!(upper.destination.endpoint.to_string(), "Upper@lab:22");
    assert_eq!(
        upper.destination.identities.as_deref().unwrap(),
        [root.path().join(".ssh/LAB")]
    );
    assert_eq!(upper.jumps[0].endpoint.host, "gateway");
    let lower = config.resolve_route("lab", &Auth::Agent).unwrap();
    assert_eq!(lower.destination.endpoint.to_string(), "Lower@lab:22");
    assert!(config.resolve_route("Lab", &Auth::Agent).is_err());
    assert_eq!(config.duplicate("LAB").unwrap().profile.name, "LAB copy");
}

#[test]
fn open_ssh_case_rules_distinguish_flags_names_and_socket_paths() {
    let (_root, config) = fixture(
        "hOsT lab\n StrictHostKeyChecking TRUE\n IdentitiesOnly YeS\n ForwardAgent NO\n\
         IdentityAgent none\n IdentityFile NONE\n GlobalKnownHostsFile NONE\n HostKeyAlias MixedTrust\n",
    );
    let direct = config
        .resolve_route("lab", &Auth::Automatic)
        .unwrap()
        .destination;
    assert!(direct.require_known && direct.identities_only);
    assert!(!direct.agent);
    assert!(direct.identities.as_deref().unwrap().is_empty());
    assert_eq!(direct.trust_name, "mixedtrust");
    for setting in [
        "IdentityAgent NONE",
        "PreferredAuthentications PUBLICKEY",
        "Ciphers AES128-CTR",
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{setting}\n"));
        assert!(
            config.resolve_route("lab", &Auth::Agent).is_err(),
            "{setting}"
        );
    }
}

#[test]
fn rejects_utf8_bom_in_connection_discovery_and_duplicate() {
    let (_root, config) = fixture("\u{feff}User required\nHost lab\n");
    for error in [
        config.resolve_route("lab", &Auth::Automatic).err(),
        config.aliases().err(),
        config.duplicate("lab").err(),
    ] {
        assert!(error.unwrap().to_string().contains("byte-order mark"));
    }
}

#[test]
fn applies_ordered_modern_intersections_of_distribution_transport_policies() {
    use russh::kex;
    // The transport lists from CentOS Stream 9 and openSUSE Leap 16 DEFAULT.
    let ciphers = "aes256-gcm@openssh.com,chacha20-poly1305@openssh.com,aes256-ctr,aes128-gcm@openssh.com,aes128-ctr";
    let macs = "hmac-sha2-256-etm@openssh.com,hmac-sha1-etm@openssh.com,umac-128-etm@openssh.com,hmac-sha2-512-etm@openssh.com,hmac-sha2-256,hmac-sha1,umac-128@openssh.com,hmac-sha2-512";
    let suffix = "curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,diffie-hellman-group-exchange-sha256,diffie-hellman-group14-sha256,diffie-hellman-group16-sha512,diffie-hellman-group18-sha512";
    for (prefix, hybrid) in [
        ("", &[][..]),
        (
            "sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,mlkem768x25519-sha256,",
            &[kex::MLKEM768X25519_SHA256][..],
        ),
    ] {
        let (root, config) = fixture(
            "Host lab\n Match final all\n Include distribution.conf\n GSSAPIAuthentication yes\n ForwardX11Trusted yes\n",
        );
        let crypto_policy = format!(
            "Ciphers {ciphers}\n MACs {macs}\n KexAlgorithms {prefix}{suffix}\n \
             GSSAPIKexAlgorithms gss-curve25519-sha256-,gss-nistp256-sha256-,gss-group14-sha256-,gss-group16-sha512-\n \
             CASignatureAlgorithms ssh-ed25519,rsa-sha2-256,rsa-sha2-512\n \
             RequiredRSASize 2048\n PubkeyAcceptedAlgorithms ssh-ed25519,rsa-sha2-256,rsa-sha2-512\n",
        );
        write_config(root.path().join(".ssh/distribution.conf"), crypto_policy).unwrap();
        let direct = config
            .resolve_route("lab", &Auth::Automatic)
            .unwrap()
            .destination;
        assert_distribution_transport(&direct.preferred, hybrid);
    }
}

fn assert_distribution_transport(preferred: &russh::Preferred, hybrid: &[russh::kex::Name]) {
    use russh::{cipher, kex, mac};
    assert_eq!(
        *preferred.cipher,
        [
            cipher::AES_256_GCM,
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_CTR,
            cipher::AES_128_GCM,
            cipher::AES_128_CTR,
        ]
    );
    assert_eq!(
        *preferred.mac,
        [
            mac::HMAC_SHA256_ETM,
            mac::HMAC_SHA512_ETM,
            mac::HMAC_SHA256,
            mac::HMAC_SHA512,
        ]
    );
    assert_eq!(
        *preferred.kex,
        [
            hybrid,
            &[
                kex::CURVE25519,
                kex::CURVE25519_PRE_RFC_8731,
                kex::ECDH_SHA2_NISTP256,
                kex::ECDH_SHA2_NISTP384,
                kex::ECDH_SHA2_NISTP521,
                kex::DH_GEX_SHA256,
                kex::DH_G14_SHA256,
                kex::DH_G16_SHA512,
                kex::DH_G18_SHA512,
                kex::EXTENSION_SUPPORT_AS_CLIENT,
                kex::EXTENSION_SUPPORT_AS_SERVER,
                kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
                kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
            ]
        ]
        .concat()
    );
}

#[test]
fn refuses_malformed_or_entirely_unsupported_algorithm_lists() {
    for (setting, expected) in [
        ("Ciphers aes128-ctr,", "Empty Ciphers algorithm name"),
        (
            "MACs hmac-sha1,umac-128@openssh.com",
            "MACs permits no supported algorithms",
        ),
        (
            "KexAlgorithms diffie-hellman-group14-sha1",
            "KexAlgorithms permits no supported algorithms",
        ),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{setting}\n"));
        let error = config.resolve_route("lab", &Auth::Automatic).err().unwrap();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn final_match_respects_initial_values_and_loads_policy_include() {
    let (root, config) = fixture(
        "Match final all\n User late\n HostName ignored\n Include %h.conf\nHost LAB\n User first\n IdentityFile key\n",
    );
    write_config(
        root.path().join(".ssh/lab.conf"),
        "Ciphers aes128-ctr\n IdentityFile late-key\n",
    )
    .unwrap();
    let direct = config
        .resolve_route("LAB", &Auth::Automatic)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.user, "first");
    assert_eq!(direct.endpoint.host, "lab");
    assert_eq!(*direct.preferred.cipher, [russh::cipher::AES_128_CTR]);
    assert_eq!(
        direct.identities.as_deref().unwrap(),
        [root.path().join("key"), root.path().join("late-key")]
    );
}

#[test]
fn suse_vendor_config_applies_only_without_a_local_system_config() {
    let (root, mut config) = fixture("Host lab\n");
    let system = root.path().join("etc/ssh");
    let vendor = root.path().join("usr/etc/ssh");
    fs::create_dir_all(&system).unwrap();
    fs::create_dir_all(&vendor).unwrap();
    config.system = Some(system.clone());
    config.vendor = Some(vendor.clone());
    write_config(vendor.join("ssh_config"), "User vendor\n").unwrap();
    assert_eq!(
        config.selected_system_config().unwrap(),
        Some(vendor.as_path())
    );
    write_config(system.join("ssh_config"), "User system\n").unwrap();
    assert_eq!(
        config.selected_system_config().unwrap(),
        Some(system.as_path())
    );
}

#[test]
fn public_key_and_rsa_policy_affect_the_resolved_route_and_copy() {
    use russh::keys::{
        HashAlg, PublicKey,
        ssh_key::{
            Mpint,
            public::{KeyData, RsaPublicKey},
        },
    };

    let (_root, config) = fixture(
        "Host lab\n PubkeyAcceptedAlgorithms ssh-rsa,rsa-sha2-256,rsa-sha2-512\n RequiredRSASize 2048\n CASignatureAlgorithms ssh-ed25519\n",
    );
    let route = config.resolve_route("lab", &Auth::Automatic).unwrap();
    let policy = &route.destination.key_policy;
    assert_eq!(
        policy.rsa_hashes().collect::<Vec<_>>(),
        [HashAlg::Sha256, HashAlg::Sha512]
    );
    let rsa_key = |high_bit| {
        let mut modulus = [0xff; 256];
        modulus[0] = high_bit;
        let modulus = Mpint::from_positive_bytes(&modulus);
        let exponent = Mpint::from_positive_bytes(&[1, 0, 1]);
        PublicKey::new(
            KeyData::Rsa(RsaPublicKey::new(exponent, modulus).unwrap()),
            "",
        )
    };
    assert!(!policy.permits_host_key(&rsa_key(0x7f)));
    assert!(policy.permits(&rsa_key(0x80)));
    let ed25519 = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[5; 32]);
    let ed25519 = russh::keys::PrivateKey::from(ed25519);
    assert!(policy.permits_host_key(ed25519.public_key()));
    assert!(!policy.permits(ed25519.public_key()));
    let warning = config.duplicate("lab").unwrap().warning.unwrap();
    assert!(warning.contains("pubkeyacceptedalgorithms") && warning.contains("requiredrsasize"));
}

#[test]
fn harmless_client_settings_leave_transport_and_authentication_unchanged() {
    let (_root, config) = fixture(
        "Host lab\n IPQoS AF21 CS1\n AddKeysToAgent NO\n UseKeychain FALSE\n GSSAPIKeyExchange no\n GSSAPIKexAlgorithms gss-curve25519-sha256-,gss-nistp256-sha256-\n  ForwardX11Trusted yes\n PreferredAuthentications publickey\n",
    );
    let direct = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    assert!(transport(&direct.preferred) == transport(&russh::Preferred::DEFAULT));
    assert_eq!(
        config.duplicate("lab").unwrap().warning.as_deref(),
        Some("Omitted OpenSSH settings: authentication restrictions.")
    );
}

#[test]
fn unsupported_client_side_effects_are_refused_and_reported_when_duplicated() {
    for (setting, key) in [
        ("AddKeysToAgent confirm 2h", "addkeystoagent"),
        ("UseKeychain yes", "usekeychain"),
        ("GSSAPIKeyExchange yes", "gssapikeyexchange"),
        ("LocalForward 9999 remote:99", "localforward"),
        ("IPQoS ef cs1 extra", "ipqos"),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{setting}\n"));
        let error = config.resolve_route("lab", &Auth::Automatic).err().unwrap();
        assert!(error.to_string().contains(key), "{error}");
        assert!(
            config
                .duplicate("lab")
                .unwrap()
                .warning
                .unwrap()
                .contains(key)
        );
    }
}

#[test]
fn duplicate_reports_configured_authentication_fallback_lost_by_explicit_method() {
    for (settings, method) in [
        ("", Method::Agent),
        (
            "PreferredAuthentications password,keyboard-interactive",
            Method::Password,
        ),
        (
            "PreferredAuthentications keyboard-interactive,password",
            Method::Interactive,
        ),
    ] {
        let (_root, config) = fixture(&format!("Host lab\n{settings}\n"));
        let draft = config.duplicate("lab").unwrap();
        assert_eq!(draft.profile.authentication, method);
        assert!(draft.warning.unwrap().contains("authentication fallback"));
    }
}
