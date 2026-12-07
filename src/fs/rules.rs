//! Discover Git rule sources and classify entries relative to their checkout.
mod config;
mod native;
mod patterns;

pub(crate) use config::excludes_file;
pub use native::IgnoreContext;
pub(super) use native::load;
pub(crate) use patterns::Patterns;

// Bound the compiled rule text retained by one directory's inherited layers.
const MAX_INHERITED_PREPARATION: usize = 32 * 1024 * 1024;

use std::{io, sync::Arc};

pub(crate) trait Reader {
    type Path: Clone + Eq;

    fn parent(path: &Self::Path) -> Option<Self::Path>;
    fn join(path: &Self::Path, part: &[u8]) -> io::Result<Self::Path>;
    fn relative(path: &Self::Path, root: &Self::Path) -> io::Result<Vec<u8>>;

    async fn admin(&mut self, path: &Self::Path) -> io::Result<Option<Admin>>;
    async fn read(&mut self, path: &Self::Path, follow: bool) -> io::Result<Option<Vec<u8>>>;
    async fn read_marker(&mut self, path: &Self::Path) -> io::Result<Option<Vec<u8>>> {
        self.read(path, true).await
    }
    async fn globals(&mut self, root: &Self::Path, git: &Self::Path)
    -> io::Result<Vec<Self::Path>>;

    fn cached_checkout(&self, _path: &Self::Path) -> Option<Option<Checkout<Self::Path>>> {
        None
    }

    async fn source(
        &mut self,
        path: Self::Path,
        follow: bool,
    ) -> io::Result<Option<Arc<Patterns>>> {
        self.read(&path, follow)
            .await?
            .map(|data| Patterns::compile(&data, 10 * 1024 * 1024).map(Arc::new))
            .transpose()
    }
}

pub(crate) enum Admin {
    Directory,
    Pointer(Vec<u8>),
}

#[derive(Clone)]
pub(crate) struct Checkout<P> {
    root: P,
    git: P,
}

pub(crate) async fn discover<R: Reader>(
    reader: &mut R,
    directory: &R::Path,
    limit: usize,
) -> io::Result<Option<Checkout<R::Path>>> {
    let mut path = directory.clone();
    for _ in 0..limit {
        if let Some(cached) = reader.cached_checkout(&path) {
            return Ok(cached);
        }
        if let Some(git) = common_directory(reader, &path).await? {
            return Ok(Some(Checkout { root: path, git }));
        }
        let Some(parent) = R::parent(&path) else {
            return Ok(None);
        };
        path = parent;
    }
    Err(io::Error::other(
        "Git repository search exceeded the directory depth limit",
    ))
}

async fn common_directory<R: Reader>(
    reader: &mut R,
    root: &R::Path,
) -> io::Result<Option<R::Path>> {
    let Some(git) = admin_root(reader, root).await? else {
        return Ok(None);
    };
    let common = reader.read_marker(&R::join(&git, b"commondir")?).await?;
    match common {
        Some(path) => R::join(&git, marker_path(&path)?).map(Some),
        None => Ok(Some(git)),
    }
}

async fn admin_root<R: Reader>(reader: &mut R, root: &R::Path) -> io::Result<Option<R::Path>> {
    let dot = R::join(root, b".git")?;
    match reader.admin(&dot).await? {
        Some(Admin::Directory) => Ok(Some(dot)),
        Some(Admin::Pointer(bytes)) => {
            let target = bytes
                .strip_prefix(b"gitdir:")
                .ok_or_else(|| io::Error::other("invalid .git file"))?;
            R::join(root, marker_path(target)?).map(Some)
        }
        None => Ok(None),
    }
}

fn marker_path(bytes: &[u8]) -> io::Result<&[u8]> {
    let path = bytes.trim_ascii();
    if path.is_empty() || path.contains(&0) {
        return Err(io::Error::other("Git marker does not contain a valid path"));
    }
    Ok(path)
}

#[derive(Default)]
pub(crate) struct Rules {
    prefix: Vec<u8>,
    layers: Vec<(usize, Arc<Patterns>)>,
    ignored_parent: bool,
}

pub(crate) async fn load_checkout<R: Reader>(
    reader: &mut R,
    directory: &R::Path,
    checkout: &Checkout<R::Path>,
) -> io::Result<Rules> {
    let mut prepared = 0;
    let mut layers = external_sources(reader, checkout, &mut prepared).await?;
    inherit_sources(reader, directory, checkout, &mut prepared, &mut layers).await?;
    let mut prefix = R::relative(directory, &checkout.root)?;
    if !prefix.is_empty() {
        prefix.push(b'/');
    }
    let ignored_parent = prefix
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == b'/')
        .any(|(index, _)| matches(&layers, &prefix[..index], true));
    Ok(Rules {
        prefix,
        layers,
        ignored_parent,
    })
}

async fn inherit_sources<R: Reader>(
    reader: &mut R,
    directory: &R::Path,
    checkout: &Checkout<R::Path>,
    prepared: &mut usize,
    layers: &mut Vec<(usize, Arc<Patterns>)>,
) -> io::Result<()> {
    for parent in lineage::<R>(directory, &checkout.root)?.into_iter().rev() {
        if let Some(rules) = reader
            .source(R::join(&parent, b".gitignore")?, false)
            .await?
        {
            let base = R::relative(&parent, &checkout.root)?.len();
            push_layer(layers, prepared, base + usize::from(base != 0), rules)?;
        }
    }
    Ok(())
}

async fn external_sources<R: Reader>(
    reader: &mut R,
    checkout: &Checkout<R::Path>,
    prepared: &mut usize,
) -> io::Result<Vec<(usize, Arc<Patterns>)>> {
    let mut layers = Vec::new();
    let mut global = reader.globals(&checkout.root, &checkout.git).await?;
    global.push(R::join(&checkout.git, b"info/exclude")?);
    for file in global {
        if let Some(rules) = reader.source(file, true).await? {
            push_layer(&mut layers, prepared, 0, rules)?;
        }
    }
    Ok(layers)
}

fn push_layer(
    layers: &mut Vec<(usize, Arc<Patterns>)>,
    prepared: &mut usize,
    start: usize,
    rules: Arc<Patterns>,
) -> io::Result<()> {
    push_layer_with_limit(layers, prepared, start, rules, MAX_INHERITED_PREPARATION)
}

fn push_layer_with_limit(
    layers: &mut Vec<(usize, Arc<Patterns>)>,
    prepared: &mut usize,
    start: usize,
    rules: Arc<Patterns>,
    limit: usize,
) -> io::Result<()> {
    let size = rules.prepared_bytes();
    if size > limit.saturating_sub(*prepared) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Git rule preparation inherited sources exceed {limit} bytes"),
        ));
    }
    *prepared += size;
    layers.push((start, rules));
    Ok(())
}

fn lineage<R: Reader>(directory: &R::Path, root: &R::Path) -> io::Result<Vec<R::Path>> {
    let mut path = directory.clone();
    let mut parents = Vec::new();
    while path != *root {
        let parent = R::parent(&path)
            .ok_or_else(|| io::Error::other("Git checkout is outside its repository"))?;
        parents.push(path);
        path = parent;
    }
    parents.push(path);
    Ok(parents)
}

impl Rules {
    pub(crate) fn patterns(&self) -> impl Iterator<Item = &Arc<Patterns>> {
        self.layers.iter().map(|(_, patterns)| patterns)
    }

    #[cfg(test)]
    pub(crate) fn from_patterns(patterns: Vec<Arc<Patterns>>) -> Self {
        Self {
            layers: patterns.into_iter().map(|patterns| (0, patterns)).collect(),
            ..Self::default()
        }
    }

    pub(crate) fn ignored(&self, name: &[u8], directory: bool, path: &mut Vec<u8>) -> bool {
        if self.ignored_parent || self.layers.is_empty() {
            return self.ignored_parent;
        }
        path.clear();
        path.extend_from_slice(&self.prefix);
        path.extend_from_slice(name);
        matches(&self.layers, path, directory)
    }
}

fn matches(layers: &[(usize, Arc<Patterns>)], path: &[u8], directory: bool) -> bool {
    layers
        .iter()
        .rev()
        .find_map(|(start, rules)| {
            let relative = path.get(*start..)?;
            if relative.is_empty() {
                return None;
            }
            rules.matched(relative, directory)
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod preparation_tests {
    use super::*;

    #[test]
    fn inherited_preparation_accepts_the_boundary_and_rejects_the_next_source() {
        let rules = Arc::new(Patterns::compile(b"one\n", 512 * 1024).unwrap());
        let size = rules.prepared_bytes();
        let mut layers = Vec::new();
        let mut prepared = 0;
        push_layer_with_limit(&mut layers, &mut prepared, 0, rules.clone(), size).unwrap();
        assert_eq!(prepared, size);
        let error = push_layer_with_limit(&mut layers, &mut prepared, 0, rules, size)
            .err()
            .unwrap();
        assert!(error.to_string().contains("inherited sources"));
        assert_eq!(prepared, size);
        assert_eq!(layers.len(), 1);
    }
}
