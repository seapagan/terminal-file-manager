use super::{Host, Search};
use crate::ssh::{
    history::{History, Recent},
    profiles::Profile,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Section {
    Recent,
    Managed,
    OpenSsh,
}

impl Section {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Recent => "Recently used",
            Self::Managed => "TFM saved hosts",
            Self::OpenSsh => "OpenSSH configuration",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub host: Host,
    pub section: Section,
}

impl Entry {
    pub(crate) fn label(&self) -> String {
        self.host.label(self.section == Section::Recent)
    }

    pub(crate) fn actions(&self) -> [bool; 4] {
        let manual = matches!(self.host, Host::Recent(_));
        let managed = matches!(self.host, Host::Managed(_));
        [
            manual,
            manual || managed,
            true,
            self.section == Section::Recent || managed,
        ]
    }
}

pub(crate) fn rebuild(
    search: &mut Search<Entry>,
    history: &History,
    profiles: &[Profile],
    aliases: &[String],
) {
    let mut remaining: Vec<_> = profiles
        .iter()
        .cloned()
        .map(Host::Managed)
        .chain(aliases.iter().cloned().map(Host::OpenSsh))
        .collect();
    let mut entries = Vec::new();
    for entry in history.entries() {
        let host = match entry {
            Recent::Manual(endpoint) => Some(Host::Recent(endpoint.clone())),
            _ => remaining
                .iter()
                .position(|host| host.recent() == *entry)
                .map(|index| remaining.remove(index)),
        };
        entries.extend(host.map(|host| Entry {
            host,
            section: Section::Recent,
        }));
    }
    remaining.sort_by_key(|host| host.label(false).to_lowercase());
    entries.extend(
        [Section::Managed, Section::OpenSsh]
            .into_iter()
            .flat_map(|section| {
                remaining
                    .iter()
                    .filter(move |host| host.section() == section)
                    .cloned()
                    .map(move |host| Entry { host, section })
            }),
    );
    search.replace(entries, Entry::label);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::{dialog::Method, endpoint::Endpoint};

    #[test]
    fn searches_sectioned_hosts_after_mru_resolves_their_source() {
        let mut history = History::default();
        let saved = |name: &str| Profile {
            name: name.into(),
            endpoint: format!("user@{name}:22"),
            authentication: Method::Agent,
            identity_file: None,
        };
        history.record(Recent::Manual(Endpoint::parse("user@manual").unwrap()));
        history.record(Recent::Managed("zebra".into()));
        history.record(Recent::OpenSsh("jump-alias".into()));
        let mut search = Search::new(Vec::new(), Entry::label).fuzzy();
        rebuild(
            &mut search,
            &history,
            &[saved("zebra"), saved("boat"), saved("apple")],
            &["jump-alias".into(), "server".into()],
        );
        let labels: Vec<_> = search
            .matches()
            .map(|(entry, label)| (entry.section, label))
            .collect();
        assert_eq!(
            labels,
            [
                (Section::Recent, "jump-alias · OpenSSH"),
                (Section::Recent, "zebra · user@zebra:22 · TFM"),
                (Section::Recent, "user@manual:22 · Manual"),
                (Section::Managed, "apple · user@apple:22"),
                (Section::Managed, "boat · user@boat:22"),
                (Section::OpenSsh, "server"),
            ]
        );
        search.query = "zbr".into();
        assert_eq!(search.matches().count(), 1);
        assert_eq!(
            search.matches().next().unwrap().0.actions(),
            [false, true, true, true]
        );
    }
}
