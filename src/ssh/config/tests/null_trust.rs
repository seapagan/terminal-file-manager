use super::*;

#[test]
fn resolves_platform_null_sources_for_trust_files_only() {
    #[cfg(windows)]
    let spellings = ["/dev/null", "NUL", "nUl", "NUL:", r"\\.\NUL"];
    #[cfg(unix)]
    let spellings = ["/dev/null"];
    let encoded =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILIG2T/B0l0gaqj3puu510tu9N1OkQ4znY3LYuEm5zCF";
    let key = russh::keys::PublicKey::from_openssh(encoded).unwrap();
    for spelling in spellings {
        let spelling = spelling.replace('\\', "\\\\");
        let (root, config) = fixture(&format!(
            "Host lab\n StrictHostKeyChecking yes\n UserKnownHostsFile \"{spelling}\" known_hosts\n\
             GlobalKnownHostsFile \"{spelling}\"\n IdentityFile NUL\n"
        ));
        fs::write(root.path().join("known_hosts"), format!("lab {encoded}\n")).unwrap();
        let direct = config
            .resolve_route("lab", &Auth::Automatic)
            .unwrap()
            .destination;
        assert!(direct.require_known);
        assert_eq!(
            direct.identities.as_deref(),
            Some([root.path().join("NUL")].as_slice())
        );
        assert_eq!(
            direct.files.load("lab").unwrap().verify(&key),
            trust::Verdict::Known
        );
        assert_eq!(
            direct.files.load("unlisted").unwrap().verify(&key),
            trust::Verdict::Unknown
        );
        assert!(direct.files.confirm("unlisted", &key, true).is_err());
        assert!(!root.path().join("tfm-known-hosts.lock").exists());
    }
}
