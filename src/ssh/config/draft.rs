use super::{Config, invalid, trust};
use crate::ssh::{dialog::Method, profiles::Profile};
use std::{collections::BTreeSet, io};

use super::{Endpoint, algorithms, read::Options};

pub(crate) struct Draft {
    pub profile: Profile,
    pub warning: Option<String>,
}

impl Config {
    pub(crate) fn duplicate(&self, alias: &str) -> io::Result<Draft> {
        let reader = self.read_with(Some(alias), true)?;
        if !reader.aliases.contains(alias) {
            return Err(invalid("OpenSSH host alias disappeared"));
        }
        let endpoint = self.endpoint(alias, &reader.options)?;
        let opts = &reader.options;
        let mut omitted = reader.omitted;
        if opts.value("proxyjump").is_some() {
            omitted.insert("proxyjump".into());
        }
        let trust_name = opts.value("hostkeyalias").map_or_else(
            || trust::identity(&endpoint.host, endpoint.port),
            str::to_owned,
        );
        self.record_trust_changes(&mut omitted, opts, alias, &endpoint, &trust_name);
        record_transport_changes(&mut omitted, opts);
        for key in [
            "pubkeyacceptedalgorithms",
            "requiredrsasize",
            "sftpsymlinkorder",
        ] {
            if opts.value(key).is_some() {
                omitted.insert(key.into());
            }
        }
        let identity_file = self.draft_identity(opts, alias, &endpoint);
        let authentication = method(opts, identity_file.is_some());
        let copy_identity = authentication == Method::Key;
        record_auth_changes(&mut omitted, opts, authentication, identity_file.is_some());
        Ok(Draft {
            profile: Profile {
                name: format!("{alias} copy"),
                endpoint: endpoint.to_string(),
                authentication,
                identity_file: if copy_identity { identity_file } else { None },
            },
            warning: notice(omitted),
        })
    }

    fn record_trust_changes(
        &self,
        omitted: &mut BTreeSet<String>,
        opts: &Options,
        alias: &str,
        endpoint: &Endpoint,
        name: &str,
    ) {
        if name != trust::identity(&endpoint.host, endpoint.port) {
            omitted.insert("hostkeyalias".into());
        }
        let (user, global) = trust::file_defaults(&self.home, self.system.as_deref());
        for (key, defaults) in [
            ("userknownhostsfile", user),
            ("globalknownhostsfile", global),
        ] {
            if opts.value(key).is_some()
                && self
                    .paths(key, opts, Vec::new(), alias, endpoint)
                    .as_ref()
                    .ok()
                    != Some(&defaults)
            {
                omitted.insert(key.into());
            }
        }
        for key in ["stricthostkeychecking", "hashknownhosts"] {
            if opts.value(key) == Some("yes") {
                omitted.insert(key.into());
            }
        }
    }

    fn draft_identity(&self, opts: &Options, alias: &str, endpoint: &Endpoint) -> Option<String> {
        let value = opts
            .values("identityfile")?
            .iter()
            .find(|value| !value.eq_ignore_ascii_case("none"))?;
        let path = self
            .expand_path(
                value,
                alias,
                endpoint,
                opts.value("hostkeyalias").unwrap_or(alias),
            )
            .ok()?;
        self.cwd.join(path).into_os_string().into_string().ok()
    }
}

fn method(opts: &Options, has_identity: bool) -> Method {
    let enabled = opts.auth_policy();
    let public_key = if has_identity {
        Method::Key
    } else {
        Method::Agent
    };
    let order = opts
        .value("preferredauthentications")
        .unwrap_or("publickey,keyboard-interactive,password");
    order
        .split(',')
        .filter_map(|method| match method {
            "publickey" => Some(public_key),
            "password" => Some(Method::Password),
            "keyboard-interactive" => Some(Method::Interactive),
            _ => None,
        })
        .find(|method| enabled.permits(*method))
        .unwrap_or(public_key)
}

fn record_auth_changes(
    omitted: &mut BTreeSet<String>,
    opts: &Options,
    method: Method,
    has_identity: bool,
) {
    if method == Method::Agent {
        for (key, restrictive) in [("identityagent", "none"), ("identitiesonly", "yes")] {
            if opts.value(key) == Some(restrictive) {
                omitted.insert(key.into());
            }
        }
    }
    let policy = opts.auth_policy();
    if policy.0.len() > 1 {
        omitted.insert("authentication fallback".into());
    }
    if !policy.permits(method)
        || method != Method::Interactive && !policy.permits(Method::Interactive)
    {
        omitted.insert("authentication restrictions".into());
    }
    record_identity_changes(omitted, opts, method, has_identity);
}

fn record_identity_changes(
    omitted: &mut BTreeSet<String>,
    opts: &Options,
    method: Method,
    has_identity: bool,
) {
    if let Some(files) = opts
        .values("identityfile")
        .filter(|_| matches!(method, Method::Agent | Method::Key))
    {
        if method == Method::Key && files.len() > 1 {
            omitted.insert("additional identity files".into());
        }
        if !has_identity && !matches!(files, [only] if only.eq_ignore_ascii_case("none")) {
            omitted.insert("identityfile".into());
        }
    }
}

fn record_transport_changes(omitted: &mut BTreeSet<String>, opts: &Options) {
    let default = russh::Preferred::DEFAULT;
    let equivalent = [
        algorithms::ciphers(opts.value("ciphers")).is_ok_and(|list| list == default.cipher),
        algorithms::exchanges(opts.value("kexalgorithms")).is_ok_and(|list| list == default.kex),
        algorithms::macs(opts.value("macs")).is_ok_and(|list| list == default.mac),
    ];
    for (key, equivalent) in ["ciphers", "kexalgorithms", "macs"]
        .into_iter()
        .zip(equivalent)
    {
        if !equivalent {
            omitted.insert(key.into());
        }
    }
}

fn notice(omitted: BTreeSet<String>) -> Option<String> {
    if omitted.is_empty() {
        return None;
    }
    Some(format!(
        "Omitted OpenSSH settings: {}.",
        omitted.into_iter().collect::<Vec<_>>().join(", ")
    ))
}
