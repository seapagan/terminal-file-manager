use super::{alias_name, invalid};
use crate::ssh::{dialog::Auth, files, trust};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

mod include;
mod settings;
use settings::{canonical_name, normalize, passive};
#[cfg(unix)]
mod permissions;
#[cfg(windows)]
#[path = "read/permissions/windows.rs"]
mod permissions;

const MAX_CONFIG_FILES: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    User(&'a Path),
    System(&'a Path),
}

impl<'a> Source<'a> {
    fn base(self) -> &'a Path {
        match self {
            Self::User(base) | Self::System(base) => base,
        }
    }
}

pub(super) struct Reader<'a> {
    original_host: Option<String>,
    home: &'a Path,
    local_user: &'a str,
    overrides: (Option<String>, Option<String>),
    allow_group_writable_config: bool,
    stack: Vec<PathBuf>,
    count: usize,
    needs_final_pass: bool,
    conditional_depth: usize,
    pub aliases: BTreeSet<String>,
    pub conditional_aliases: BTreeSet<String>,
    pub skipped_includes: Option<(usize, io::Error)>,
    pub options: Options,
    pub draft: bool,
    pub omitted: BTreeSet<String>,
}

struct Section {
    active: bool,
    conditional: bool,
}

impl<'a> Reader<'a> {
    pub fn new(
        home: &'a Path,
        local_user: &'a str,
        host: Option<&str>,
        (user, port): (Option<&str>, Option<&str>),
        allow_group_writable_config: bool,
    ) -> Self {
        Self {
            original_host: host.map(str::to_owned),
            home,
            local_user,
            overrides: (user.map(str::to_owned), port.map(str::to_owned)),
            allow_group_writable_config,
            stack: Vec::new(),
            count: 0,
            needs_final_pass: false,
            conditional_depth: 0,
            aliases: BTreeSet::new(),
            conditional_aliases: BTreeSet::new(),
            skipped_includes: None,
            options: Options::default(),
            draft: false,
            omitted: BTreeSet::new(),
        }
    }

    pub(super) fn begin_final_pass(&mut self) -> io::Result<bool> {
        let Some(alias) = self
            .original_host
            .as_deref()
            .filter(|_| self.needs_final_pass)
        else {
            return Ok(false);
        };
        // OpenSSH freezes the resolved hostname before re-reading the files.
        let mut hostname = self.options.hostname(alias)?;
        if hostname.parse::<std::net::IpAddr>().is_err() {
            hostname.make_ascii_lowercase();
        }
        self.options
            .values
            .insert("hostname".into(), vec![hostname]);
        self.options.final_pass = true;
        self.count = 0;
        Ok(true)
    }

    pub fn file(&mut self, path: &Path, source: Source<'_>, parse_only: bool) -> io::Result<()> {
        let file = files::regular(path).map_err(|e| at(path, e));
        self.count += usize::from(!matches!(file, Ok(None)));
        if self.count > MAX_CONFIG_FILES {
            return Err(at(path, invalid("SSH Include file limit exceeded")));
        }
        let Some(file) = file? else {
            return Ok(());
        };
        #[cfg(any(unix, windows))]
        permissions::check(&file, source, self.allow_group_writable_config)
            .map_err(|e| at(path, e))?;
        let data =
            files::text(file, 1_048_576, "SSH config exceeds 1 MiB").map_err(|e| at(path, e))?;
        if data.starts_with('\u{feff}') {
            return Err(at(
                path,
                "UTF-8 byte-order mark is unsupported in OpenSSH config",
            ));
        }
        let physical = path.canonicalize().map_err(|e| at(path, e))?;
        if self.stack.contains(&physical) {
            return Err(at(path, invalid("SSH Include cycle")));
        }
        self.stack.push(physical);
        let result = self.read_lines(&data, path, source, parse_only);
        self.stack.pop();
        result
    }

    fn read_lines(
        &mut self,
        data: &str,
        path: &Path,
        source: Source<'_>,
        parse_only: bool,
    ) -> io::Result<()> {
        let mut section = Section {
            active: !parse_only,
            conditional: false,
        };
        for (line, text) in data.lines().enumerate() {
            self.line(text, source, &mut section, parse_only)
                .map_err(|error| at(path, format_args!("line {}: {error}", line + 1)))?;
        }
        Ok(())
    }

    fn line(
        &mut self,
        text: &str,
        source: Source<'_>,
        section: &mut Section,
        parse_only: bool,
    ) -> io::Result<()> {
        let Some((keyword, tail)) = directive(text) else {
            return Ok(());
        };
        if matches!(keyword.as_str(), "proxyjump" | "proxycommand") {
            return self.routing(&keyword, tail, section.active);
        }
        let words = directive_values(&keyword, tail)?;
        match keyword.as_str() {
            "host" | "match" => *section = self.section(&keyword, &words, parse_only)?,
            // Inactive includes can request a final pass, but supply no settings.
            "include" => self.include(words, source, section.conditional, !section.active)?,
            _ => self.setting(keyword, words, section.active)?,
        }
        Ok(())
    }

    fn section(
        &mut self,
        keyword: &str,
        words: &[String],
        parse_only: bool,
    ) -> io::Result<Section> {
        if keyword == "host" {
            return Ok(Section {
                active: !parse_only && self.host(words),
                conditional: true,
            });
        }
        let mut section = self.match_section(words)?;
        section.active &= !parse_only;
        Ok(section)
    }

    fn match_section(&mut self, words: &[String]) -> io::Result<Section> {
        if matches!(words, [condition] if condition.eq_ignore_ascii_case("all")) {
            return Ok(Section {
                active: true,
                conditional: false,
            });
        }
        if final_match(words) {
            self.needs_final_pass = true;
            return Ok(Section {
                active: self.options.final_pass || self.original_host.is_none(),
                conditional: true,
            });
        }
        if self.original_host.is_none() {
            return Ok(Section {
                active: false,
                conditional: true,
            });
        }
        if self.draft {
            self.omitted.insert("Match".into());
            return Ok(Section {
                active: false,
                conditional: true,
            });
        }
        Err(invalid(
            "SSH Match supports only 'all', 'final' or 'final all'",
        ))
    }

    fn routing(&mut self, keyword: &str, tail: &str, active: bool) -> io::Result<()> {
        if !active || self.original_host.is_none() {
            return Ok(());
        }
        let result = self.options.route(keyword, tail);
        self.previewable(keyword, result)
    }

    fn setting(&mut self, keyword: String, words: Vec<String>, active: bool) -> io::Result<()> {
        if !active || self.original_host.is_none() {
            return Ok(());
        }
        let result = self.options.apply(keyword.clone(), words);
        self.previewable(&keyword, result)
    }

    fn previewable(&mut self, keyword: &str, result: io::Result<()>) -> io::Result<()> {
        if !self.draft {
            return result;
        }
        if result.is_err() {
            self.omitted.insert(keyword.into());
        }
        Ok(())
    }

    fn host(&mut self, patterns: &[String]) -> bool {
        if let Some(alias) = &self.original_host {
            let host = self
                .options
                .value("hostname")
                .filter(|_| self.options.final_pass)
                .unwrap_or(alias);
            let active = host_matches(patterns, host);
            if active && host == alias && patterns.contains(alias) {
                self.aliases.insert(alias.clone());
            }
            return active;
        }
        let aliases = if self.conditional_depth == 0 {
            &mut self.aliases
        } else {
            &mut self.conditional_aliases
        };
        aliases.extend(
            patterns
                .iter()
                .filter(|p| alias_name(p) && host_matches(patterns, p))
                .cloned(),
        );
        true
    }
}

fn host_matches(patterns: &[String], host: &str) -> bool {
    let matches = |pattern: &str| trust::wildcard_case(pattern.as_bytes(), host.as_bytes(), true);
    patterns.iter().any(|p| !p.starts_with('!') && matches(p))
        && !patterns
            .iter()
            .filter_map(|p| p.strip_prefix('!'))
            .any(matches)
}

fn final_match(words: &[String]) -> bool {
    let [condition, rest @ ..] = words else {
        return false;
    };
    condition.eq_ignore_ascii_case("final")
        && (rest.is_empty() || matches!(rest, [all] if all.eq_ignore_ascii_case("all")))
}

fn directive(text: &str) -> Option<(String, &str)> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('#') {
        return None;
    }
    let end = text
        .find(|c: char| c.is_ascii_whitespace() || c == '=')
        .unwrap_or(text.len());
    let tail = text[end..].trim_start();
    Some((
        text[..end].to_ascii_lowercase(),
        tail.strip_prefix('=').unwrap_or(tail).trim_start(),
    ))
}

fn required_words(tail: &str) -> io::Result<Vec<String>> {
    let words = words(tail)?;
    if words.is_empty() {
        return Err(invalid("SSH directive needs a value"));
    }
    Ok(words)
}

fn directive_values(keyword: &str, tail: &str) -> io::Result<Vec<String>> {
    if keyword == "remotecommand" && !tail.is_empty() {
        return Ok(vec![tail.trim_end().into()]);
    }
    required_words(tail)
}

fn at(path: &Path, error: impl std::fmt::Display) -> io::Error {
    invalid(&format!("SSH config {}: {error}", path.display()))
}

#[derive(Default)]
enum Routing {
    #[default]
    Unset,
    NoJump,
    Claimed,
    Suppressed,
}

#[derive(Default)]
pub(super) struct Options {
    values: BTreeMap<String, Vec<String>>,
    routing: Routing,
    final_pass: bool,
}

impl Options {
    pub fn values(&self, key: &str) -> Option<&[String]> {
        self.values.get(key).map(Vec::as_slice)
    }
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values(key).map(|v| v[0].as_str())
    }

    pub fn hostname(&self, alias: &str) -> io::Result<String> {
        let host = self.value("hostname").unwrap_or(alias);
        if self.final_pass {
            return Ok(host.into());
        }
        super::expand(host, |token| match token {
            '%' => Some("%"),
            'h' => Some(alias),
            _ => None,
        })
    }

    fn apply(&mut self, keyword: String, values: Vec<String>) -> io::Result<()> {
        let keyword = canonical_name(keyword);
        if let Some(valid) = passive(&keyword, &values) {
            return if valid {
                Ok(())
            } else {
                Err(unsupported(&keyword))
            };
        }
        match keyword.as_str() {
            "identityfile" if values.len() == 1 => {
                let files = self.values.entry(keyword).or_default();
                if !files.contains(&values[0]) {
                    files.extend(values);
                }
            }
            "userknownhostsfile" | "globalknownhostsfile" => {
                self.values.entry(keyword).or_insert(values);
            }
            _ if values.len() == 1 => self.single(keyword, values)?,
            _ => return Err(unsupported(&keyword)),
        }
        Ok(())
    }

    pub(super) fn suppress_nested_routing(&mut self) {
        self.routing = Routing::Suppressed;
    }

    fn route(&mut self, key: &str, raw: &str) -> io::Result<()> {
        let jump = key == "proxyjump";
        if matches!(self.routing, Routing::Claimed | Routing::Suppressed)
            || jump && matches!(self.routing, Routing::NoJump)
        {
            return Ok(());
        }
        if raw.eq_ignore_ascii_case("none") {
            self.routing = if jump {
                Routing::NoJump
            } else {
                Routing::Claimed
            };
            return Ok(());
        }
        self.routing = Routing::Claimed;
        if jump {
            let values = required_words(raw)?;
            if values.len() == 1 && !values[0].eq_ignore_ascii_case("none") {
                self.values.insert(key.into(), values);
                return Ok(());
            }
        }
        Err(invalid(&format!(
            "Unsupported SSH routing directive: {key}"
        )))
    }

    fn single(&mut self, key: String, mut values: Vec<String>) -> io::Result<()> {
        if self.values.contains_key(&key) {
            return Ok(());
        }
        if !normalize(&key, &mut values[0]) {
            return Err(unsupported(&key));
        }
        self.values.insert(key, values);
        Ok(())
    }

    pub fn check_auth(&self, auth: &Auth) -> io::Result<()> {
        use crate::ssh::dialog::Method;
        let method = match auth {
            Auth::Agent | Auth::Key(..) => Method::Key,
            Auth::Password(_) => Method::Password,
            Auth::Interactive => Method::Interactive,
            Auth::Automatic => Method::Automatic,
        };
        if !self.auth_policy().permits(method) {
            return Err(invalid(
                "Selected authentication is disabled by this OpenSSH configuration",
            ));
        }
        Ok(())
    }

    pub fn auth_policy(&self) -> super::AuthPolicy {
        use crate::ssh::dialog::Method;
        let order = self
            .value("preferredauthentications")
            .unwrap_or("publickey,keyboard-interactive,password");
        let directives = [
            ("publickey", "pubkeyauthentication", Method::Key),
            (
                "keyboard-interactive",
                "kbdinteractiveauthentication",
                Method::Interactive,
            ),
            ("password", "passwordauthentication", Method::Password),
        ];
        let mut methods = Vec::new();
        for name in order.split(',') {
            if let Some((_, setting, method)) =
                directives.iter().find(|(value, _, _)| *value == name)
                && self.value(setting) != Some("no")
                && !methods.contains(method)
            {
                methods.push(*method);
            }
        }
        super::AuthPolicy(methods)
    }
}

fn unsupported(key: &str) -> io::Error {
    invalid(&format!("Unsupported SSH directive or setting: {key}"))
}

fn words(input: &str) -> io::Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = None;
    let mut quote = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' if word.is_none() => break,
            '"' | '\'' => quote_character(ch, &mut word, &mut quote),
            '\\' if chars.peek().is_some_and(|&ch| escapable(ch, quote)) => {
                word.get_or_insert_with(String::new)
                    .push(chars.next().expect("escaped character was peeked"));
            }
            ch if separates_word(ch, quote) => words.extend(word.take()),
            ch => word.get_or_insert_with(String::new).push(ch),
        }
    }
    if quote.is_some() {
        return Err(invalid("unclosed quote in SSH config"));
    }
    words.extend(word);
    Ok(words)
}

fn separates_word(ch: char, quote: Option<char>) -> bool {
    matches!(ch, ' ' | '\t') && quote.is_none()
}

fn escapable(ch: char, quote: Option<char>) -> bool {
    matches!(ch, '\\' | '"' | '\'') || (ch == ' ' && quote.is_none())
}

fn quote_character(ch: char, word: &mut Option<String>, quote: &mut Option<char>) {
    let word = word.get_or_insert_with(String::new);
    match quote {
        None => *quote = Some(ch),
        Some(active) if *active == ch => *quote = None,
        _ => word.push(ch),
    }
}
