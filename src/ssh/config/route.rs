use super::{Auth, Config, Direct, Endpoint, invalid, read::Options};
use crate::ssh::endpoint::split_address;
use std::io;

const MAX_JUMPS: usize = 8;

#[derive(Clone)]
pub(crate) struct Route {
    pub destination: Direct,
    pub jumps: Vec<Direct>,
}

impl Route {
    pub(crate) fn compatible(&self, other: &Self) -> bool {
        self.destination.compatible(&other.destination)
            && self.jumps.len() == other.jumps.len()
            && self
                .jumps
                .iter()
                .zip(&other.jumps)
                .all(|(a, b)| a.compatible(b))
    }
}

impl Config {
    pub(crate) fn resolve_route(&self, alias: &str, auth: &Auth) -> io::Result<Route> {
        let alias = alias.to_ascii_lowercase();
        let reader = self.read(Some(&alias))?;
        if !reader.aliases.contains(&alias) {
            return Err(invalid(
                "Unknown OpenSSH host alias. Choose a configured host or enter user@host[:port]",
            ));
        }
        let opts = reader.options;
        opts.check_auth(auth)?;
        let endpoint = self.endpoint(&alias, &opts)?;
        let mut jumps = Vec::new();
        self.expand_jumps(&opts, &mut vec![endpoint.clone()], &mut jumps)?;
        let destination = self.connection(&alias, endpoint, opts)?;
        Ok(Route { destination, jumps })
    }

    fn expand_jumps(
        &self,
        options: &Options,
        seen: &mut Vec<Endpoint>,
        jumps: &mut Vec<Direct>,
    ) -> io::Result<()> {
        let Some(chain) = options.value("proxyjump") else {
            return Ok(());
        };
        for (index, hop) in chain.split(',').enumerate() {
            self.add_jump(hop, index != 0, seen, jumps)?;
        }
        Ok(())
    }

    fn add_jump(
        &self,
        hop: &str,
        routed: bool,
        seen: &mut Vec<Endpoint>,
        jumps: &mut Vec<Direct>,
    ) -> io::Result<()> {
        if seen.len() > MAX_JUMPS {
            return Err(invalid("ProxyJump supports at most eight jump hosts"));
        }
        let (user, address) = hop
            .rsplit_once('@')
            .map_or((None, hop), |(user, address)| (Some(user), address));
        // Parse the hop before matching Host sections. The explicit user and port
        // override the corresponding settings, but do not select the section.
        let (alias, suffix) =
            split_address(address).ok_or_else(|| invalid("Invalid ProxyJump hop"))?;
        let port = suffix.strip_prefix(':');
        let reader = self.read_routed(Some(&alias), false, routed, (user, port))?;
        let opts = reader.options;
        opts.check_auth(&Auth::Automatic)?;
        let endpoint = self.endpoint_with(&alias, &opts, user, port)?;
        if seen.contains(&endpoint) {
            return Err(invalid(&format!("ProxyJump cycle at {endpoint}")));
        }
        seen.push(endpoint.clone());
        self.expand_jumps(&opts, seen, jumps)?;
        let mut jump = self.connection(&alias, endpoint, opts)?;
        jump.jump = true;
        jumps.push(jump);
        Ok(())
    }
}
