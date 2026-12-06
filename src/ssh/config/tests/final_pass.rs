use super::*;
use crate::ssh::dialog::Method;

#[test]
fn reparses_host_blocks_for_the_resolved_name_only_when_requested() {
    let body = "Host lab\n HostName real.example.com\n\
                Host real.example.com\n StrictHostKeyChecking yes\n PasswordAuthentication no\n";
    for final_pass in [false, true] {
        let tail = if final_pass {
            "Match final all\n Port 2222\n"
        } else {
            ""
        };
        let (_root, config) = fixture(&format!("{body}{tail}"));
        let direct = config
            .resolve_route("lab", &Auth::Automatic)
            .unwrap()
            .destination;
        assert_eq!(direct.endpoint.host, "real.example.com");
        assert_eq!(direct.endpoint.port, if final_pass { 2222 } else { 22 });
        assert_eq!(direct.require_known, final_pass);
        assert_eq!(direct.auth_policy.permits(Method::Password), !final_pass);
        let password = Auth::Password(Default::default());
        if final_pass {
            let error = config.resolve_route("lab", &password).err().unwrap();
            assert!(error.to_string().contains("authentication is disabled"));
        } else {
            assert!(config.resolve_route("lab", &password).is_ok());
        }
    }
}

#[test]
fn final_pass_keeps_the_original_alias_for_includes_and_first_values() {
    let (root, config) = fixture(
        "Host LAB\n HostName %h.Example.COM\n User first\n Port 2200\n PasswordAuthentication no\n\
         Include reparse.conf\n IdentityFile ~/.ssh/%n\n\
         Host lab.example.com !LAB\n HostName wrong.example.com\n User later\n Port 9999\n\
         PasswordAuthentication yes\n Include policy-%n-%h-%p.conf\n",
    );
    let ssh = root.path().join(".ssh");
    write_config(ssh.join("reparse.conf"), "MaTcH FiNaL AlL\n").unwrap();
    write_config(
        ssh.join("policy-LAB-lab.example.com-2200.conf"),
        "Host lab.example.com !LAB\n KbdInteractiveAuthentication no\n StrictHostKeyChecking yes\n",
    )
    .unwrap();
    let route = config.resolve_route("LAB", &Auth::Automatic).unwrap();
    assert_eq!(
        route.destination.endpoint.to_string(),
        "first@lab.example.com:2200"
    );
    assert_eq!(
        route.destination.identities.as_deref(),
        Some([ssh.join("LAB")].as_slice())
    );
    assert!(route.destination.require_known);
    assert!(route.destination.auth_policy.permits(Method::Key));
    assert!(!route.destination.auth_policy.permits(Method::Password));
    assert!(!route.destination.auth_policy.permits(Method::Interactive));
    assert!(
        config
            .aliases()
            .unwrap()
            .aliases
            .contains(&"LAB".to_owned())
    );
    assert_eq!(config.duplicate("LAB").unwrap().profile.name, "LAB copy");
}

#[test]
fn final_pass_rejects_unsupported_routing_before_returning_a_destination() {
    let (_root, config) = fixture(
        "Host lab\n HostName real.example.com\n\
         Host real.example.com\n ProxyCommand unsupported\n\
         Match final\n",
    );
    let error = config.resolve_route("lab", &Auth::Automatic).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("Unsupported SSH routing directive: proxycommand")
    );
}

#[test]
fn final_pass_does_not_expand_a_frozen_hostname_twice() {
    let (_root, config) = fixture("Host lab\n HostName %%h\n Match final\n");
    let error = config.resolve_route("lab", &Auth::Automatic).err().unwrap();
    assert!(error.to_string().contains("Invalid HostName"));
}

#[test]
fn inactive_includes_can_request_a_final_pass_without_applying_settings() {
    let (root, config) = fixture(
        "Host unrelated\n Include inactive.conf\n\
         Host lab\n HostName real.example.com\n\
         Host real.example.com\n StrictHostKeyChecking yes\n PasswordAuthentication no\n",
    );
    write_config(
        root.path().join(".ssh/inactive.conf"),
        "Match final\n HostName wrong.example.com\n Port 9999\n\
         Host lab real.example.com\n User wrong\n ProxyCommand unsupported\n",
    )
    .unwrap();
    let direct = config
        .resolve_route("lab", &Auth::Automatic)
        .unwrap()
        .destination;
    assert_eq!(direct.endpoint.to_string(), "local@real.example.com:22");
    assert!(direct.require_known);
    assert!(!direct.auth_policy.permits(Method::Password));
}
