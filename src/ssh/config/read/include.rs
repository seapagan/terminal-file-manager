use super::{MAX_CONFIG_FILES, Reader, Source, invalid};
use crate::ssh::key_picker;
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
};

const HOST_TOKEN_GLOB: &str = "{*,.*}";

#[cfg(unix)]
fn unescape_include_hashes(pattern: String) -> String {
    if !pattern.contains("\\#") {
        return pattern;
    }
    // OpenSSH's Unix glob consumes escapes after the config lexer. Decode
    // only the backslash runs before hashes, which are literal glob characters.
    let mut decoded = String::with_capacity(pattern.len());
    for part in pattern.split_inclusive('#') {
        if let Some(prefix) = part.strip_suffix('#') {
            let literal = prefix.trim_end_matches('\\');
            decoded.push_str(literal);
            decoded.extend(std::iter::repeat_n(
                '\\',
                (prefix.len() - literal.len()) / 2,
            ));
            decoded.push('#');
        } else {
            decoded.push_str(part);
        }
    }
    decoded
}

impl Reader<'_> {
    pub(super) fn include(
        &mut self,
        patterns: Vec<String>,
        source: Source<'_>,
        conditional: bool,
        parse_only: bool,
    ) -> io::Result<()> {
        if parse_only && self.original_host.is_none() {
            return Ok(());
        }
        self.conditional_depth += usize::from(conditional);
        let result = self.include_files(patterns, source, parse_only);
        self.conditional_depth -= usize::from(conditional);
        result
    }

    fn include_files(
        &mut self,
        patterns: Vec<String>,
        source: Source<'_>,
        parse_only: bool,
    ) -> io::Result<()> {
        for pattern in patterns {
            let (path, speculative) = match self.include_path(&pattern, source) {
                Err(_) if self.original_host.is_none() && self.conditional_depth != 0 => continue,
                result => result?,
            };
            let paths = expand_glob(&path, speculative)?;
            self.conditional_depth += usize::from(speculative);
            let result = paths
                .iter()
                .try_for_each(|file| self.include_file(file, source, speculative, parse_only));
            self.conditional_depth -= usize::from(speculative);
            result?;
        }
        Ok(())
    }

    fn include_file(
        &mut self,
        path: &Path,
        source: Source<'_>,
        speculative: bool,
        parse_only: bool,
    ) -> io::Result<()> {
        match self.file(path, source, parse_only) {
            // A failed candidate is local to this probe. Exhausting the shared
            // file budget stops discovery even when the failure is nested.
            Err(error) if speculative && self.count <= MAX_CONFIG_FILES => {
                match &mut self.skipped_includes {
                    Some((count, _)) => *count += 1,
                    skipped => *skipped = Some((1, error)),
                }
                Ok(())
            }
            result => result,
        }
    }

    fn include_path(&self, pattern: &str, source: Source<'_>) -> io::Result<(PathBuf, bool)> {
        if pattern.is_empty() || pattern.contains("${") {
            return Err(invalid("Unsupported SSH Include path expansion"));
        }
        let (value, speculative) = self.expand_include(pattern)?;
        #[cfg(unix)]
        let value = unescape_include_hashes(value);
        if value.starts_with('~')
            && (!value.starts_with("~/") || matches!(source, Source::System(_)))
        {
            return Err(invalid("Unsupported SSH Include path expansion"));
        }
        Ok((
            source
                .base()
                .join(key_picker::expand(Path::new(&value), self.home)),
            speculative,
        ))
    }

    fn expand_include(&self, pattern: &str) -> io::Result<(String, bool)> {
        let hostname = self
            .original_host
            .as_deref()
            .map(|alias| self.options.hostname(alias))
            .transpose()?;
        let mut speculative = false;
        let value = super::super::expand(pattern, |token| {
            if self.original_host.is_none() && matches!(token, 'h' | 'n' | 'k' | 'p' | 'r') {
                // Values selected by conditional settings are only known when
                // resolving a host. Collect candidates and resolve each by name.
                speculative = true;
                Some(if token == 'p' {
                    "[0-9]*"
                } else {
                    HOST_TOKEN_GLOB
                })
            } else {
                self.include_token(token, hostname.as_deref())
            }
        })
        .map_err(|_| invalid("Unsupported SSH Include path expansion"))?;
        Ok((value, speculative))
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
            'n' => self.original_host.as_deref(),
            'k' => options.value("hostkeyalias").or(hostname),
            _ => None,
        }
    }
}

fn expand_glob(pattern: &Path, speculative: bool) -> io::Result<Vec<PathBuf>> {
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
            // A token can produce a literal leading dot during real resolution.
            let allow_dot =
                text.starts_with('.') || (speculative && text.starts_with(HOST_TOKEN_GLOB));
            paths = expand_component(paths, &matcher, allow_dot, &mut visited)?;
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
