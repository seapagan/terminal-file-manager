use super::{Config, invalid, trust};
use crate::ssh::{dialog::Method, profiles::Profile};
use std::io;

impl Config {
    pub(crate) fn duplicate(&self, alias: &str) -> io::Result<(Profile, String)> {
        let reader = self.read_with(Some(alias), true)?;
        if !reader.aliases.contains(alias) {
            return Err(invalid("OpenSSH host alias disappeared"));
        }
        let endpoint = self.endpoint(alias, &reader.options)?;
        let opts = &reader.options;
        let mut omitted = reader.omitted;
        let trust_name = opts.value("hostkeyalias").map_or_else(
            || trust::identity(&endpoint.host, endpoint.port),
            str::to_owned,
        );
        let identity_file = self.draft_identity(opts, alias, &endpoint, &trust_name);
        let authentication = method(opts, identity_file.is_some());
        let copy_identity = authentication == Method::Key;
        if let Some(files) = opts.values("identityfile") {
            if identity_file.is_none() || !copy_identity {
                omitted.insert("identityfile".into());
            }
            if files.len() > 1 {
                omitted.insert("additional identity files".into());
            }
        }
        Ok((
            Profile {
                name: format!("{alias} copy"),
                endpoint: endpoint.to_string(),
                authentication,
                identity_file: if copy_identity { identity_file } else { None },
            },
            notice(omitted),
        ))
    }

    fn draft_identity(
        &self,
        opts: &super::read::Options,
        alias: &str,
        endpoint: &super::Endpoint,
        trust: &str,
    ) -> Option<String> {
        let value = opts
            .values("identityfile")?
            .iter()
            .find(|value| value.as_str() != "none")?;
        self.path(value, alias, endpoint, trust)
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }
}

fn method(opts: &super::read::Options, has_identity: bool) -> Method {
    let password_first = opts
        .value("preferredauthentications")
        .is_some_and(|value| value.split(',').next() == Some("password"));
    if opts.value("pubkeyauthentication") == Some("no") || password_first {
        Method::Password
    } else if has_identity {
        Method::Key
    } else {
        Method::Agent
    }
}

fn notice(omitted: std::collections::BTreeSet<String>) -> String {
    let policy = "The copy uses TFM's direct connection and default host trust.";
    if omitted.is_empty() {
        policy.into()
    } else {
        format!(
            "Omitted OpenSSH settings: {}. {policy}",
            omitted.into_iter().collect::<Vec<_>>().join(", ")
        )
    }
}
