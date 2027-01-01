use super::*;

#[test]
fn sftp_symlink_order_follows_host_and_include_precedence() {
    let (root, config) = fixture(
        "IgnoreUnknown SFTPSymlinkOrder\nInclude order.conf\nHost lab\n HostName example.org\n SFTPSymlinkOrder target-first\nHost other\n Port 2222\n",
    );
    write_config(
        root.path().join(".ssh/order.conf"),
        "Host lab\n SFTPSymlinkOrder LINK-FIRST\n",
    )
    .unwrap();

    let lab = config
        .resolve_route("lab", &Auth::Agent)
        .unwrap()
        .destination;
    let other = config
        .resolve_route("other", &Auth::Agent)
        .unwrap()
        .destination;
    assert_eq!(lab.endpoint.host, "example.org");
    assert_eq!(lab.symlink_order.as_deref(), Some("link-first"));
    assert_eq!(other.symlink_order, None);

    for (alias, omitted) in [("lab", true), ("other", false)] {
        let draft = config.duplicate(alias).unwrap();
        assert_eq!(
            draft
                .warning
                .as_deref()
                .is_some_and(|notice| notice.contains("sftpsymlinkorder")),
            omitted,
            "{alias}"
        );
    }

    let mut changed = lab.clone();
    changed.symlink_order = Some("target-first".into());
    assert!(!lab.compatible(&changed));
}

#[test]
fn invalid_symlink_order_is_rejected_when_its_host_is_selected() {
    let (_root, config) =
        fixture("Host lab\n SFTPSymlinkOrder targetpath-linkpath\nHost other\n Port 2222\n");
    let error = config.resolve_route("lab", &Auth::Agent).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("sftpsymlinkorder"));
    assert!(config.resolve_route("other", &Auth::Agent).is_ok());
}
