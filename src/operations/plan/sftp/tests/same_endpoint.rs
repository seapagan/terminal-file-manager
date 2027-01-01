use super::*;

fn same_endpoint_plan(source: &[u8], name: &[u8], permissions: u32, destination: &[u8]) -> Plan {
    let mut plan = download_plan(source, name, permissions);
    let route = plan.sftp.as_mut().unwrap();
    route.route = SftpRoute::SameEndpoint;
    route.destination = Some(remote(destination));
    plan
}

#[test]
fn native_move_rejects_exact_self_and_subtree_targets() {
    for destination in [b"/source".as_slice(), b"/source/tree/child"] {
        let plan = same_endpoint_plan(b"/source/tree", b"tree", 0o40755, destination);
        let error = plan
            .validate_sftp_route(SftpRoute::SameEndpoint, Default::default(), false)
            .unwrap_err();
        assert!(error.to_string().contains("overlaps a selected SSH source"));
    }
    let plan = same_endpoint_plan(b"/source/tree", b"tree", 0o40755, b"/source/tree-other");
    plan.validate_sftp_route(SftpRoute::SameEndpoint, Default::default(), false)
        .unwrap();
}

#[test]
fn target_with_another_selected_sources_name_is_rejected() {
    let mut plan = same_endpoint_plan(b"/source/a", b"a", 0o100644, b"/source");
    let other = download_plan(b"/source/b", b"b", 0o100644);
    plan.operands.extend(other.operands);
    plan.incoming_name = Some("b".into());

    let error = plan
        .validate_sftp_route(SftpRoute::SameEndpointStream, Default::default(), false)
        .unwrap_err();

    assert!(error.to_string().contains("overlaps a selected SSH source"));
}

#[test]
fn refresh_includes_the_same_endpoint_move_source_but_not_a_copy_source() {
    let mut plan = same_endpoint_plan(b"/source/file", b"file", 0o100644, b"/destination");
    let source = remote(b"/source");
    let destination = remote(b"/destination");
    assert!(plan.affects_sftp_directory(&source));
    assert!(plan.affects_sftp_directory(&destination));
    assert!(!plan.affects_sftp_directory(&remote(b"/unrelated")));

    plan.operation = Operation::Copy;
    assert!(!plan.affects_sftp_directory(&source));
    assert!(plan.affects_sftp_directory(&destination));
}

#[test]
fn relay_allows_equal_protocol_names_only_on_independent_services() {
    let mut plan = same_endpoint_plan(b"/source/file", b"file", 0o100644, b"/source");
    let route = plan.sftp.as_mut().unwrap();
    route.route = SftpRoute::Relay;
    for address in ["fixture@other", "fixture@host:2222", "other@HOST"] {
        plan.sftp.as_mut().unwrap().destination = Some(relay_root(address, b"/source"));
        let result = plan.validate_sftp_route(SftpRoute::Relay, Default::default(), false);
        if address == "other@HOST" {
            assert!(result.unwrap_err().to_string().contains("same SSH service"));
        } else {
            result.unwrap();
        }
    }
}

fn relay_root(address: &str, path: &[u8]) -> SftpPath {
    SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse(address).unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        path,
    )
    .unwrap()
}

#[test]
fn relay_refuses_different_views_of_a_file_or_its_subtree_before_dispatch() {
    // The second login is rooted at /srv/jail. Neither alias shares a path prefix.
    for (mode, target) in [
        (0o100644, b"/data".as_slice()),
        (0o40755, b"/data/item/child"),
    ] {
        let mut plan = download_plan(b"/srv/jail/data/item", b"item", mode);
        let route = plan.sftp.as_mut().unwrap();
        route.route = SftpRoute::Relay;
        route.source = Some(remote(b"/srv/jail/data"));
        route.destination = Some(relay_root("other@host", target));
        for operation in [Operation::Move, Operation::Copy] {
            plan.operation = operation;
            let error = plan
                .validate_sftp_route(SftpRoute::Relay, Options { checksum: true }, false)
                .unwrap_err();
            assert!(error.to_string().contains("same SSH service"));
        }
    }
}
