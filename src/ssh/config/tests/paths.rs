use super::*;

#[test]
fn global_trust_filenames_keep_percent_and_environment_syntax_literal() {
    let (root, config) = fixture(
        "Host lab\n HostName real.example.com\n Port 2222\n HostKeyAlias key-alias\n UserKnownHostsFile ~/.ssh/user-%k\n GlobalKnownHostsFile ~/.ssh/global-%k ./global-${HOME} ./global-%n\n",
    );
    let route = config.resolve_route("lab", &Auth::Agent).unwrap();
    assert!(
        route.destination.files
            == trust::Files::new(
                vec![root.path().join(".ssh/user-key-alias")],
                vec![
                    root.path().join(".ssh/global-%k"),
                    root.path().join("global-${HOME}"),
                    root.path().join("global-%n"),
                ],
                false
            )
    );
}

#[test]
fn relative_credentials_and_duplicate_use_the_client_working_directory() {
    let (root, mut config) = fixture(
        "Include hosts.conf\nHost lab\n IdentityFile ./keys/client\n UserKnownHostsFile ./pins\n",
    );
    write_config(
        root.path().join(".ssh/hosts.conf"),
        "Host lab\n User included\n",
    )
    .unwrap();
    let work = root.path().join("work");
    config.cwd.clone_from(&work);
    let destination = config
        .resolve_route("lab", &Auth::Automatic)
        .unwrap()
        .destination;
    let identity = work.join("./keys/client");
    assert_eq!(destination.endpoint.user, "included");
    assert_eq!(
        destination.identities.as_deref().unwrap(),
        [identity.as_path()]
    );
    let (_, global) = trust::file_defaults(root.path(), None);
    assert!(destination.files == trust::Files::new(vec![work.join("./pins")], global, false));
    assert_eq!(
        config
            .duplicate("lab")
            .unwrap()
            .profile
            .identity_file
            .as_deref(),
        identity.to_str()
    );
}

#[test]
fn trust_filename_k_uses_original_alias_or_host_key_alias() {
    let (_root, config) = fixture(
        "Host lab\n HostName real.example.com\n Port 2222\n UserKnownHostsFile ~/.ssh/known-%k\n IdentityFile none\n",
    );
    let direct = config
        .resolve_route("lab", &Auth::Automatic)
        .unwrap()
        .destination;
    assert_eq!(direct.trust_name, "[real.example.com]:2222");
    let (_, global) = trust::file_defaults(&config.home, None);
    assert!(
        direct.files == trust::Files::new(vec![config.home.join(".ssh/known-lab")], global, false)
    );
}

#[test]
fn final_pass_and_jump_preserve_each_hosts_k_expansion() {
    let (root, config) = fixture(
        "Host lab\n HostName real.example.com\n Port 2222\n ProxyJump gateway\n Include policy-%n.conf\nHost gateway\n HostName jump.example.com\n UserKnownHostsFile ~/.ssh/jump-%k\nMatch final all\n Port 2200\n",
    );
    write_config(
        root.path().join(".ssh/policy-lab.conf"),
        "Host lab\n UserKnownHostsFile ~/.ssh/main-%k\n",
    )
    .unwrap();
    let route = config.resolve_route("lab", &Auth::Automatic).unwrap();
    let (_, global) = trust::file_defaults(root.path(), None);
    assert!(
        route.destination.files
            == trust::Files::new(
                vec![root.path().join(".ssh/main-lab")],
                global.clone(),
                false
            )
    );
    assert_eq!(route.destination.trust_name, "[real.example.com]:2222");
    assert!(
        route.jumps[0].files
            == trust::Files::new(vec![root.path().join(".ssh/jump-gateway")], global, false)
    );
    assert_eq!(route.jumps[0].trust_name, "[jump.example.com]:2200");
}
