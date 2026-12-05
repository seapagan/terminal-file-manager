use super::{Reader, Source, invalid};
use crate::ssh::key_picker;
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
};

impl Reader<'_> {
    pub(super) fn include(
        &mut self,
        patterns: Vec<String>,
        source: Source<'_>,
        conditional: bool,
    ) -> io::Result<()> {
        self.conditional_depth += usize::from(conditional);
        let result = self.include_files(patterns, source);
        self.conditional_depth -= usize::from(conditional);
        result
    }

    fn include_files(&mut self, patterns: Vec<String>, source: Source<'_>) -> io::Result<()> {
        for pattern in patterns {
            let path = match self.include_path(&pattern, source) {
                Err(_) if self.host.is_none() && self.conditional_depth != 0 => continue,
                result => result?,
            };
            if let Some(path) = path {
                for file in expand_glob(&path)? {
                    self.file(&file, source)?;
                }
            }
        }
        Ok(())
    }

    fn include_path(&self, pattern: &str, source: Source<'_>) -> io::Result<Option<PathBuf>> {
        if pattern.is_empty() || pattern.contains("${") {
            return Err(invalid("Unsupported SSH Include path expansion"));
        }
        let Some(value) = self.expand_include(pattern)? else {
            return Ok(None);
        };
        if value.starts_with('~')
            && (!value.starts_with("~/") || matches!(source, Source::System(_)))
        {
            return Err(invalid("Unsupported SSH Include path expansion"));
        }
        Ok(Some(
            source
                .base()
                .join(key_picker::expand(Path::new(&value), self.home)),
        ))
    }

    fn expand_include(&self, pattern: &str) -> io::Result<Option<String>> {
        let hostname = self
            .host
            .as_deref()
            .map(|alias| self.include_hostname(alias))
            .transpose()?;
        let mut unresolved = false;
        let value = super::super::expand(pattern, |token| {
            let value = self.include_token(token, hostname.as_deref());
            if value.is_none() && self.host.is_none() && matches!(token, 'h' | 'n' | 'k') {
                unresolved = true;
                Some("")
            } else {
                value
            }
        })
        .map_err(|_| invalid("Unsupported SSH Include path expansion"))?;
        Ok((!unresolved).then_some(value))
    }

    fn include_hostname(&self, alias: &str) -> io::Result<String> {
        super::super::expand(
            self.options.value("hostname").unwrap_or(alias),
            |token| match token {
                '%' => Some("%"),
                'h' => Some(alias),
                _ => None,
            },
        )
    }

    fn include_token<'a>(&'a self, token: char, hostname: Option<&'a str>) -> Option<&'a str> {
        let options = &self.options;
        match token {
            '%' => Some("%"),
            'd' => self.home.to_str(),
            'u' => Some(self.local_user),
            'p' => self
                .overrides
                .1
                .as_deref()
                .or(options.value("port"))
                .or(Some("22")),
            'r' => self
                .overrides
                .0
                .as_deref()
                .or(options.value("user"))
                .or(Some(self.local_user)),
            'h' => hostname,
            'n' => self.host.as_deref(),
            'k' => options.value("hostkeyalias").or(hostname),
            _ => None,
        }
    }
}

fn expand_glob(pattern: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = vec![PathBuf::new()];
    let mut visited = 0;
    for part in pattern.components() {
        let text = part
            .as_os_str()
            .to_str()
            .ok_or_else(|| invalid("non-Unicode SSH Include pattern"))?;
        if matches!(part, Component::Normal(_)) && text.contains(['*', '?', '[']) {
            let matcher = globset::GlobBuilder::new(text)
                .case_insensitive(cfg!(windows))
                .backslash_escape(false)
                .build()
                .map_err(io::Error::other)?
                .compile_matcher();
            paths = expand_component(paths, &matcher, text.starts_with('.'), &mut visited)?;
        } else {
            for path in &mut paths {
                path.push(part);
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

fn expand_component(
    paths: Vec<PathBuf>,
    matcher: &globset::GlobMatcher,
    explicit_dot: bool,
    visited: &mut usize,
) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    for path in paths {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        for entry in entries {
            *visited += 1;
            if *visited > MAX_INCLUDE_MATCHES {
                return Err(invalid("SSH Include directory scan limit exceeded"));
            }
            let entry = entry?;
            if matches_component(matcher, &entry.file_name(), explicit_dot) {
                result.push(entry.path());
            }
        }
    }
    Ok(result)
}

fn matches_component(matcher: &globset::GlobMatcher, name: &OsStr, explicit_dot: bool) -> bool {
    (explicit_dot || !name.as_encoded_bytes().starts_with(b".")) && matcher.is_match(name)
}

const MAX_INCLUDE_MATCHES: usize = 4096;
