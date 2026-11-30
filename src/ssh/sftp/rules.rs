//! Cache compiled rule sources and directory results for one authenticated SSH session.
mod checkout;

use std::{collections::HashMap, io, sync::Arc};

use ignore::Match;
use russh_sftp::{client::SftpSession, protocol::SftpString};
use tokio::sync::oneshot;

use crate::{
    fs::rules::{Patterns, ignored_by},
    navigation::remote_parent,
};

use super::{CONNECT_TIMEOUT, Session, timeout};

const CACHE_LIMIT: usize = 96;
const MAX_DEPTH: usize = 64;

type Source = Option<Arc<Patterns>>;

#[derive(Default)]
pub(in crate::ssh) struct Cache {
    sources: HashMap<(Vec<u8>, bool), Source>,
    directories: HashMap<SftpString, Arc<Rules>>,
    global: Option<Vec<u8>>,
}

struct Rules {
    directory: Vec<u8>,
    checkout: Option<checkout::Checkout>,
    layers: Vec<(Vec<u8>, Arc<Patterns>)>,
    ignored_parent: bool,
}

impl Session {
    pub(crate) async fn sftp_ignore(
        &self,
        path: &SftpString,
        entries: &[(SftpString, bool)],
        refresh: bool,
        cancelled: oneshot::Receiver<()>,
    ) -> io::Result<std::collections::HashSet<SftpString>> {
        let mut cancelled = Some(cancelled);
        let rules = self.sftp_rules(path, refresh, &mut cancelled).await?;
        let mut cancelled = cancelled.expect("SFTP cancellation receiver");
        let mut ignored = std::collections::HashSet::new();
        for (name, directory) in entries {
            if cancelled.try_recv().is_ok() {
                return Err(super::interrupted());
            }
            if rules.ignored(name.as_bytes(), *directory) {
                ignored.insert(name.clone());
            }
        }
        Ok(ignored)
    }

    async fn sftp_rules(
        &self,
        path: &SftpString,
        refresh: bool,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> io::Result<Arc<Rules>> {
        let mut cache = self.ignore.lock().await;
        if refresh {
            *cache = Cache::default();
        }
        if let Some(rules) = cache.directories.get(path) {
            return Ok(rules.clone());
        }
        if cache.sources.len() >= CACHE_LIMIT || cache.directories.len() >= CACHE_LIMIT {
            *cache = Cache::default();
        }
        let rules = self
            .with_sftp(cancelled, async |sftp| {
                timeout(CONNECT_TIMEOUT, cache.load(sftp, path))
                    .await
                    .map_err(|_| super::timed_out("SFTP ignore rules timed out"))?
            })
            .await?;
        cache.directories.insert(path.clone(), rules.clone());
        Ok(rules)
    }
}

impl Cache {
    async fn load(&mut self, sftp: &SftpSession, path: &SftpString) -> io::Result<Arc<Rules>> {
        let directory = checkout::resolve(sftp, path).await?;
        let mut rules = Rules {
            checkout: self.repository(sftp, &directory).await?,
            directory,
            layers: Vec::new(),
            ignored_parent: false,
        };
        if let Some(repository) = &rules.checkout {
            rules.layers = self.layers(sftp, &rules.directory, repository).await?;
            rules.ignored_parent = ancestors(&rules.directory)
                .take_while(|path| *path != repository.root)
                .any(|path| rules.matches(path, true));
        }
        Ok(Arc::new(rules))
    }

    async fn repository(
        &self,
        sftp: &SftpSession,
        directory: &[u8],
    ) -> io::Result<Option<checkout::Checkout>> {
        for parent in ancestors(directory).take(MAX_DEPTH) {
            if let Some(cached) = self.directories.get(&SftpString::from(parent)) {
                return Ok(cached.checkout.clone());
            }
            if let Some(checkout) = checkout::find(sftp, parent).await? {
                return Ok(Some(checkout));
            }
            if remote_parent(parent).is_none() {
                return Ok(None);
            }
        }
        Err(io::Error::other(
            "SFTP repository search exceeded the directory depth limit",
        ))
    }

    async fn layers(
        &mut self,
        sftp: &SftpSession,
        directory: &[u8],
        checkout: &checkout::Checkout,
    ) -> io::Result<Vec<(Vec<u8>, Arc<Patterns>)>> {
        let mut result = Vec::new();
        if self.global.is_none() {
            self.global = Some(checkout::global(sftp).await?);
        }
        let global = self.global.clone().expect("remote excludes path");
        for path in [global, join(&checkout.git, b"info/exclude")] {
            if let Some(source) = self.source(sftp, path, true).await? {
                result.push((checkout.root.clone(), source));
            }
        }
        let parents: Vec<_> = ancestors(directory)
            .take_while(|path| *path != checkout.root)
            .collect();
        for parent in std::iter::once(checkout.root.as_slice()).chain(parents.into_iter().rev()) {
            if let Some(source) = self
                .source(sftp, join(parent, b".gitignore"), false)
                .await?
            {
                result.push((parent.to_vec(), source));
            }
        }
        Ok(result)
    }

    async fn source(
        &mut self,
        sftp: &SftpSession,
        path: Vec<u8>,
        follow: bool,
    ) -> io::Result<Source> {
        let key = (path, follow);
        if let Some(value) = self.sources.get(&key) {
            return Ok(value.clone());
        }
        let source = checkout::text(sftp, &key.0, follow)
            .await?
            .map(|text| Patterns::compile(&text).map(Arc::new))
            .transpose()?;
        self.sources.insert(key, source.clone());
        Ok(source)
    }
}

impl Rules {
    fn ignored(&self, name: &[u8], directory: bool) -> bool {
        self.ignored_parent || self.matches(&join(&self.directory, name), directory)
    }

    fn matches(&self, path: &[u8], directory: bool) -> bool {
        ignored_by(self.layers.iter().rev().map(|(base, source)| {
            let relative = path.strip_prefix(base.as_slice()).and_then(|rest| {
                if base.ends_with(b"/") {
                    Some(rest)
                } else {
                    rest.strip_prefix(b"/")
                }
            });
            relative.map_or(Match::None, |relative| source.matched(relative, directory))
        }))
    }
}

fn ancestors(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::successors(Some(path), |path| remote_parent(path))
}

fn join(base: &[u8], part: &[u8]) -> Vec<u8> {
    if part.starts_with(b"/") {
        return part.to_vec();
    }
    let mut path = base.to_vec();
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(part);
    path
}
