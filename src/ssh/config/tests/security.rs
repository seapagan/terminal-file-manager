use super::*;
use russh::keys::{
    HashAlg, PublicKey,
    ssh_key::{
        Mpint,
        public::{KeyData, RsaPublicKey},
    },
};

#[test]
fn rsa_fallback_uses_only_permitted_sha2_hashes() {
    use crate::ssh::private_key::select_rsa_hash;
    use HashAlg::{Sha256, Sha512};
    for (setting, advertised, selected) in [
        ("rsa-sha2-256", Some(Some(Sha512)), Some(Sha256)),
        ("rsa-sha2-512", Some(Some(Sha256)), None),
        ("rsa-sha2-512", None, Some(Sha512)),
        ("rsa-sha2-256", None, Some(Sha256)),
        ("rsa-sha2-512", Some(None), None),
    ] {
        let (_root, config) = fixture(&format!("Host lab\nPubkeyAcceptedAlgorithms {setting}\n"));
        let direct = config
            .resolve_route("lab", &Auth::Automatic)
            .unwrap()
            .destination;
        assert_eq!(
            select_rsa_hash(&direct.key_policy, advertised),
            selected,
            "{setting} {advertised:?}"
        );
    }
}

#[tokio::test]
async fn required_rsa_size_blocks_host_confirmation_before_trust_is_written() {
    let (root, config) = fixture("Host lab\nRequiredRSASize 3072\n");
    let direct = config
        .resolve_route("lab", &Auth::Automatic)
        .unwrap()
        .destination;
    let modulus = Mpint::from_positive_bytes(&[0xff; 256]);
    let exponent = Mpint::from_positive_bytes(&[1, 0, 1]);
    let host = PublicKey::new(
        KeyData::Rsa(RsaPublicKey::new(exponent, modulus).unwrap()),
        "",
    );
    let error = crate::ssh::trust::confirmed(&direct, host, true, None)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("RequiredRSASize"));
    assert!(!root.path().join(".ssh/known_hosts").exists());
}

#[test]
fn conditional_match_rejection_distinguishes_discovery_and_duplication() {
    let (_root, config) =
        fixture("Host lab\n Match user unsupported\n PasswordAuthentication no\n");
    assert_eq!(config.aliases().unwrap().aliases, ["lab"]);
    assert!(config.resolve_route("lab", &Auth::Automatic).is_err());
    assert!(
        config
            .duplicate("lab")
            .unwrap()
            .warning
            .unwrap()
            .contains("Match")
    );
}

#[test]
fn validates_inactive_suite_syntax_without_enabling_unavailable_mechanisms() {
    let (_root, config) = fixture("Host lab\n IPQoS EF 32\n CASignatureAlgorithms -ssh-rsa\n");
    config.resolve_route("lab", &Auth::Automatic).unwrap();
    for setting in [
        "Ciphers aes128-ctr,invalid/algorithm",
        "UnrecognisedSetting yes",
        "IPQoS unknown",
    ] {
        let (_root, config) = fixture(&format!("Host lab\n {setting}\n"));
        assert!(
            config.resolve_route("lab", &Auth::Automatic).is_err(),
            "{setting}"
        );
    }
}
