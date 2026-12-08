use super::*;

type Case = (&'static str, fn(&mut Direct));

#[test]
fn direct_compatibility_compares_every_effective_connection_field() {
    let (_root, config) = fixture("Host example\nHost strict\nRequiredRSASize 3072\n");
    let direct = config
        .resolve_route("example", &Auth::Automatic)
        .unwrap()
        .destination;
    let key_policy = config
        .resolve_route("strict", &Auth::Automatic)
        .unwrap()
        .destination
        .key_policy;
    let mut changed = direct.clone();
    assert!(direct.compatible(&changed));
    changed.key_policy = key_policy;
    assert!(!direct.compatible(&changed), "user-key policy");

    let cases: &[Case] = &[
        ("host", |other| other.endpoint.host.push_str(".changed")),
        ("user", |other| other.endpoint.user.push_str("-changed")),
        ("port", |other| other.endpoint.port += 1),
        ("trust name", |other| other.trust_name.push_str(".changed")),
        ("known-host files", |other| {
            other.files = trust::Files::new(vec![], vec![], false)
        }),
        ("require known host", |other| {
            other.require_known = !other.require_known
        }),
        ("identity files", |other| other.identities = None),
        ("SSH agent availability", |other| other.agent = !other.agent),
        ("SSH agent identity policy", |other| {
            other.identities_only = !other.identities_only
        }),
        ("authentication policy", |other| {
            other.auth_policy.0.reverse()
        }),
    ];
    assert_incompatible_changes(&direct, cases);
}

#[test]
fn direct_compatibility_compares_each_transport_preference() {
    let (_root, config) = fixture("Host example\n");
    let direct = config
        .resolve_route("example", &Auth::Automatic)
        .unwrap()
        .destination;
    let cases: &[Case] = &[
        ("key exchanges", |other| {
            other.preferred.kex = Cow::Borrowed(&[])
        }),
        ("host keys", |other| {
            other.preferred.key = Cow::Borrowed(&[])
        }),
        ("host certificates", |other| {
            other.preferred.host_key_certificates =
                Cow::Borrowed(&[russh::keys::Algorithm::Ed25519]);
        }),
        ("ciphers", |other| {
            other.preferred.cipher = Cow::Borrowed(&[])
        }),
        ("MACs", |other| other.preferred.mac = Cow::Borrowed(&[])),
        ("compression", |other| {
            other.preferred.compression = Cow::Borrowed(&[])
        }),
    ];
    assert_incompatible_changes(&direct, cases);
}

fn assert_incompatible_changes(direct: &Direct, cases: &[Case]) {
    for (field, change) in cases {
        let mut changed = direct.clone();
        change(&mut changed);
        assert!(!direct.compatible(&changed), "{field}");
    }
}
