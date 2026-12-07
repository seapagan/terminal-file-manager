//! Cache compiled rule sources and directory results for one authenticated SSH session.
mod checkout;

use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Arc,
};

use russh_sftp::{client::SftpSession, protocol::SftpString};
use tokio::sync::oneshot;

use crate::{
    fs::rules::{Admin, Checkout, Patterns, Reader, Rules, discover, load_checkout},
    navigation::remote_parent,
};

use super::{CONNECT_TIMEOUT, Session, Work};

const CACHE_LIMIT: usize = 96;
const CACHE_PREPARED_LIMIT: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

type Source = Option<Arc<Patterns>>;

#[derive(Default)]
pub(in crate::ssh) struct Cache {
    sources: HashMap<(Vec<u8>, bool), Source>,
    directories: HashMap<SftpString, Arc<CachedRules>>,
    globals: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

struct CachedRules {
    checkout: Option<Checkout<Vec<u8>>>,
    rules: Rules,
}

impl Session {
    pub(crate) async fn sftp_ignore(
        &self,
        path: &SftpString,
        entries: &[(SftpString, bool)],
        refresh: bool,
        cancelled: oneshot::Receiver<()>,
    ) -> io::Result<HashSet<SftpString>> {
        let mut cancelled = Some(cancelled);
        if entries.is_empty() {
            if refresh {
                tokio::select! {
                    biased;
                    () = super::cancellation(&mut cancelled) => return Err(super::interrupted()),
                    mut cache = self.ignore.lock() => *cache = Cache::default(),
                }
            }
            return Ok(HashSet::new());
        }
        self.channel_capacity(&mut cancelled).await?;
        let rules = self.sftp_rules(path, refresh, &mut cancelled).await?;
        classify(
            &rules.rules,
            entries,
            cancelled.expect("SFTP cancellation receiver"),
        )
    }

    async fn sftp_rules(
        &self,
        path: &SftpString,
        refresh: bool,
        cancelled: &mut Option<oneshot::Receiver<()>>,
    ) -> io::Result<Arc<CachedRules>> {
        let mut cache = tokio::select! {
            biased;
            () = super::cancellation(cancelled) => return Err(super::interrupted()),
            cache = self.ignore.lock() => cache,
        };
        if refresh {
            *cache = Cache::default();
        }
        if let Some(rules) = cache.directories.get(path) {
            return Ok(rules.clone());
        }
        if cache.sources.len() >= CACHE_LIMIT || cache.directories.len() >= CACHE_LIMIT {
            *cache = Cache::default();
        }
        let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
        let rules = loop {
            let result = self
                .with_sftp(Work::Ignore, cancelled, async |sftp| {
                    tokio::time::timeout_at(deadline, cache.load(sftp, path))
                        .await
                        .map_err(|_| super::timed_out("SFTP ignore rules timed out"))?
                })
                .await;
            match result {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && tokio::time::Instant::now() < deadline => {}
                result => break result?,
            }
        };
        cache.insert_directory_with_limit(path.clone(), rules.clone(), CACHE_PREPARED_LIMIT);
        Ok(rules)
    }
}

fn classify(
    rules: &Rules,
    entries: &[(SftpString, bool)],
    mut cancelled: oneshot::Receiver<()>,
) -> io::Result<HashSet<SftpString>> {
    let mut ignored = HashSet::new();
    let mut path = Vec::new();
    for (name, directory) in entries {
        if cancelled.try_recv() != Err(oneshot::error::TryRecvError::Empty) {
            return Err(super::interrupted());
        }
        if rules.ignored(name.as_bytes(), *directory, &mut path) {
            ignored.insert(name.clone());
        }
    }
    Ok(ignored)
}

impl Cache {
    fn insert_source(&mut self, key: (Vec<u8>, bool), source: Source) {
        self.insert_source_with_limit(key, source, CACHE_PREPARED_LIMIT);
    }

    fn insert_source_with_limit(&mut self, key: (Vec<u8>, bool), source: Source, limit: usize) {
        let size = source.as_ref().map_or(0, |rules| rules.prepared_bytes());
        self.sources.insert(key.clone(), source.clone());
        if self.retained_bytes() > limit {
            *self = Self::default();
            if size <= limit {
                self.sources.insert(key, source);
            }
        }
    }

    fn insert_directory_with_limit(
        &mut self,
        path: SftpString,
        rules: Arc<CachedRules>,
        limit: usize,
    ) {
        self.directories.insert(path.clone(), rules.clone());
        if self.retained_bytes() > limit {
            *self = Self::default();
            self.directories.insert(path.clone(), rules);
            if self.retained_bytes() > limit {
                self.directories.remove(&path);
            }
        }
    }

    fn retained_bytes(&self) -> usize {
        let mut seen = HashSet::new();
        self.sources
            .values()
            .flatten()
            .chain(
                self.directories
                    .values()
                    .flat_map(|item| item.rules.patterns()),
            )
            .filter(|patterns| seen.insert(Arc::as_ptr(patterns)))
            .fold(0, |total, patterns| {
                total.saturating_add(patterns.prepared_bytes())
            })
    }

    async fn load(
        &mut self,
        sftp: &SftpSession,
        path: &SftpString,
    ) -> io::Result<Arc<CachedRules>> {
        let directory = checkout::resolve(sftp, path).await?;
        let mut reader = Remote { sftp, cache: self };
        let checkout = discover(&mut reader, &directory, MAX_DEPTH).await?;
        let rules = match &checkout {
            Some(checkout) => load_checkout(&mut reader, &directory, checkout).await?,
            None => Rules::default(),
        };
        Ok(Arc::new(CachedRules { checkout, rules }))
    }
}

struct Remote<'a> {
    sftp: &'a SftpSession,
    cache: &'a mut Cache,
}

impl Reader for Remote<'_> {
    type Path = Vec<u8>;

    fn parent(path: &Self::Path) -> Option<Self::Path> {
        remote_parent(path).map(<[u8]>::to_vec)
    }

    fn join(path: &Self::Path, part: &[u8]) -> io::Result<Self::Path> {
        Ok(join(path, part))
    }

    fn relative(path: &Self::Path, root: &Self::Path) -> io::Result<Vec<u8>> {
        if path == root {
            return Ok(Vec::new());
        }
        path.strip_prefix(root.as_slice())
            .and_then(|relative| {
                root.ends_with(b"/")
                    .then_some(relative)
                    .or_else(|| relative.strip_prefix(b"/"))
            })
            .map(<[u8]>::to_vec)
            .ok_or_else(|| io::Error::other("SFTP path is outside its Git checkout"))
    }

    async fn admin(&mut self, path: &Self::Path) -> io::Result<Option<Admin>> {
        checkout::admin(self.sftp, path).await
    }

    async fn read(&mut self, path: &Self::Path, follow: bool) -> io::Result<Option<Vec<u8>>> {
        checkout::optional_read(self.sftp, path, follow).await
    }

    fn cached_checkout(&self, path: &Self::Path) -> Option<Option<Checkout<Self::Path>>> {
        self.cache
            .directories
            .get(&SftpString::from(path.as_slice()))
            .map(|rules| rules.checkout.clone())
    }

    async fn globals(
        &mut self,
        root: &Self::Path,
        git: &Self::Path,
    ) -> io::Result<Vec<Self::Path>> {
        if let Some(global) = self.cache.globals.get(root) {
            return Ok(global.clone().into_iter().collect());
        }
        let global = checkout::global(self.sftp, root, git).await?;
        self.cache.globals.insert(root.clone(), global.clone());
        Ok(global.into_iter().collect())
    }

    async fn source(&mut self, path: Self::Path, follow: bool) -> io::Result<Source> {
        let key = (path, follow);
        if let Some(value) = self.cache.sources.get(&key) {
            return Ok(value.clone());
        }
        let source = self
            .read(&key.0, follow)
            .await?
            .map(|bytes| Patterns::compile(&bytes, 512 * 1024).map(Arc::new))
            .transpose()?;
        self.cache.insert_source(key, source.clone());
        Ok(source)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_remote_rules_evict_old_sources_and_directory_results_at_budget() {
        let first = Arc::new(Patterns::compile(b"first\n", 512 * 1024).unwrap());
        let second = Arc::new(Patterns::compile(b"second\n", 512 * 1024).unwrap());
        let mut cache = Cache::default();
        let limit = first.prepared_bytes() + second.prepared_bytes() - 1;
        cache.insert_source_with_limit((b"first".to_vec(), false), Some(first), limit);
        cache.insert_directory_with_limit(
            SftpString::from(&b"/repo"[..]),
            Arc::new(CachedRules {
                checkout: None,
                rules: Rules::default(),
            }),
            limit,
        );
        cache.insert_source_with_limit((b"second".to_vec(), false), Some(second), limit);
        assert_eq!(cache.sources.len(), 1);
        assert!(cache.sources.contains_key(&(b"second".to_vec(), false)));
        assert!(cache.directories.is_empty());
        assert!(cache.retained_bytes() <= limit);
    }

    #[test]
    fn directory_result_retains_sources_evicted_during_its_construction() {
        let first = Arc::new(Patterns::compile(b"first\n", 512 * 1024).unwrap());
        let second = Arc::new(Patterns::compile(b"second\n", 512 * 1024).unwrap());
        let limit = first.prepared_bytes() + second.prepared_bytes() - 1;
        let mut cache = Cache::default();
        cache.insert_source_with_limit((b"first".to_vec(), false), Some(first.clone()), limit);
        let result = Arc::new(CachedRules {
            checkout: None,
            rules: Rules::from_patterns(vec![first.clone(), second.clone()]),
        });
        cache.insert_source_with_limit((b"second".to_vec(), false), Some(second), limit);
        cache.insert_directory_with_limit(SftpString::from(&b"/repo"[..]), result.clone(), limit);
        let mut seen = HashSet::new();
        let retained: usize = cache
            .sources
            .values()
            .flatten()
            .chain(
                cache
                    .directories
                    .values()
                    .flat_map(|item| item.rules.patterns()),
            )
            .filter(|patterns| seen.insert(Arc::as_ptr(patterns)))
            .map(|patterns| patterns.prepared_bytes())
            .sum();
        assert!(retained <= limit, "retained {retained} exceeds {limit}");
        assert!(cache.directories.is_empty());
        let entries = [(SftpString::from(&b"first"[..]), false)];
        let (sender, receiver) = oneshot::channel();
        assert!(
            classify(&result.rules, &entries, receiver)
                .unwrap()
                .contains(&entries[0].0)
        );
        drop(sender);
    }

    #[test]
    fn shared_source_and_directory_pattern_is_charged_once() {
        let pattern = Arc::new(Patterns::compile(b"shared\n", 512 * 1024).unwrap());
        let limit = pattern.prepared_bytes();
        let mut cache = Cache::default();
        cache.insert_source_with_limit((b"shared".to_vec(), false), Some(pattern.clone()), limit);
        let path = SftpString::from(&b"/repo"[..]);
        cache.insert_directory_with_limit(
            path.clone(),
            Arc::new(CachedRules {
                checkout: None,
                rules: Rules::from_patterns(vec![pattern]),
            }),
            limit,
        );
        assert_eq!(cache.retained_bytes(), limit);
        assert!(cache.sources.contains_key(&(b"shared".to_vec(), false)));
        assert!(cache.directories.contains_key(&path));
    }

    #[test]
    fn classification_stops_when_cancellation_completes() {
        let rules = Rules::default();
        let entries = [(SftpString::from(&b"entry"[..]), false)];
        for sent in [true, false] {
            let (cancel, cancelled) = oneshot::channel();
            if sent {
                cancel.send(()).unwrap();
            } else {
                drop(cancel);
            }
            assert_eq!(
                classify(&rules, &entries, cancelled).map_err(|error| error.kind()),
                Err(io::ErrorKind::Interrupted),
                "cancellation sent: {sent}"
            );
        }
    }

    #[test]
    fn classification_continues_while_cancellation_is_pending() {
        let (cancel, cancelled) = oneshot::channel();
        let entries = [(SftpString::from(&b"entry"[..]), false)];
        assert!(
            classify(&Rules::default(), &entries, cancelled)
                .unwrap()
                .is_empty()
        );
        drop(cancel);
    }
}
