use super::super::algorithms;

pub(super) fn canonical_name(keyword: String) -> String {
    match keyword.as_str() {
        "challengeresponseauthentication" => "kbdinteractiveauthentication".into(),
        "pubkeyacceptedkeytypes" => "pubkeyacceptedalgorithms".into(),
        _ => keyword,
    }
}

pub(super) fn passive(key: &str, values: &[String]) -> Option<bool> {
    Some(match key {
        // OpenSSH can ignore TFM-only options in shared configuration files.
        // TFM continues to reject unrecognized active options.
        "ignoreunknown"
        | "sendenv"
        | "setenv"
        | "visualhostkey"
        | "loglevel"
        | "xauthlocation"
        | "serveraliveinterval"
        | "serveralivecountmax"
        | "tcpkeepalive"
        | "compression"
        | "gssapiauthentication"
        | "hostbasedauthentication" => true,
        "ipqos" => valid_ipqos(values),
        "gssapikexalgorithms" => {
            matches!(values, [value] if value.split(',').all(algorithms::algorithm_name))
        }
        // TFM authenticates raw keys and does not use CA certificates.
        "casignaturealgorithms" => {
            matches!(values, [value] if algorithms::valid_list(value))
        }
        _ => return None,
    })
}

pub(super) fn normalize(key: &str, value: &mut String) -> bool {
    match key {
        "hostname"
        | "port"
        | "user"
        | "preferredauthentications"
        | "ciphers"
        | "kexalgorithms"
        | "macs"
        | "pubkeyacceptedalgorithms" => true,
        "hostkeyalias" => {
            value.make_ascii_lowercase();
            true
        }
        "sftpsymlinkorder" => {
            value.make_ascii_lowercase();
            crate::ssh::SymlinkOrder::from_config(value).is_some()
        }
        "stricthostkeychecking" => matches!(flag(value), "yes" | "ask"),
        "identitiesonly"
        | "pubkeyauthentication"
        | "passwordauthentication"
        | "kbdinteractiveauthentication"
        | "hashknownhosts"
        | "forwardx11trusted" => matches!(flag(value), "yes" | "no"),
        "canonicalizehostname"
        | "forwardagent"
        | "forwardx11"
        | "batchmode"
        | "checkhostip"
        | "updatehostkeys"
        | "requesttty"
        | "gssapidelegatecredentials"
        | "gssapikeyexchange"
        | "addkeystoagent"
        | "usekeychain" => flag(value) == "no",
        "identityagent" => value == "none",
        "remotecommand" | "controlpath" => value.eq_ignore_ascii_case("none"),
        "requiredrsasize" => value.parse::<u32>().is_ok(),
        _ => false,
    }
}

fn flag(value: &mut String) -> &str {
    value.make_ascii_lowercase();
    match value.as_str() {
        "true" => *value = "yes".into(),
        "false" => *value = "no".into(),
        _ => {}
    }
    value
}

fn valid_ipqos(values: &[String]) -> bool {
    values.len() <= 2
        && values.iter().all(|value| {
            let name = value.to_ascii_lowercase();
            match name.as_bytes() {
                [b'a', b'f', b'1'..=b'4', b'1'..=b'3'] | [b'c', b's', b'0'..=b'7'] => true,
                _ => {
                    matches!(
                        name.as_str(),
                        "none" | "ef" | "le" | "va" | "lowdelay" | "throughput" | "reliability"
                    ) || name.parse::<u8>().is_ok()
                }
            }
        })
}
