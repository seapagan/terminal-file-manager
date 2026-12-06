use super::{alias_name, invalid};
use crate::ssh::{dialog::Auth, files, trust};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

mod include;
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
    host: Option<String>,
    home: &'a Path,
    local_user: &'a str,
    overrides: (Option<String>, Option<String>),
    stack: Vec<PathBuf>,
    count: usize,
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
    ) -> Self {
        Self {
            host: host.map(str::to_ascii_lowercase),
            home,
            local_user,
            overrides: (user.map(str::to_owned), port.map(str::to_owned)),
            stack: Vec::new(),
            count: 0,
            conditional_depth: 0,
            aliases: BTreeSet::new(),
            conditional_aliases: BTreeSet::new(),
            skipped_includes: None,
            options: Options::default(),
            draft: false,
            omitted: BTreeSet::new(),
        }
    }

    pub fn file(&mut self, path: &Path, source: Source<'_>) -> io::Result<()> {
        let file = files::regular(path).map_err(|e| at(path, e));
        self.count += usize::from(!matches!(file, Ok(None)));
        if self.count > MAX_CONFIG_FILES {
            return Err(at(path, invalid("SSH Include file limit exceeded")));
        }
        let Some(file) = file? else {
            return Ok(());
        };
        #[cfg(any(unix, windows))]
        permissions::check(&file, source).map_err(|e| at(path, e))?;
        let data =
            files::text(file, 1_048_576, "SSH config exceeds 1 MiB").map_err(|e| at(path, e))?;
        let physical = path.canonicalize().map_err(|e| at(path, e))?;
        if self.stack.contains(&physical) {
            return Err(at(path, invalid("SSH Include cycle")));
        }
        self.stack.push(physical);
        let result = self.read_lines(&data, path, source);
        self.stack.pop();
        result
    }

    fn read_lines(&mut self, data: &str, path: &Path, source: Source<'_>) -> io::Result<()> {
        let mut section = Section {
            active: true,
            conditional: false,
        };
        for (line, text) in data.lines().enumerate() {
            self.line(text, source, &mut section)
                .map_err(|error| at(path, format_args!("line {}: {error}", line + 1)))?;
        }
        Ok(())
    }

    fn line(&mut self, text: &str, source: Source<'_>, section: &mut Section) -> io::Result<()> {
        let Some((keyword, tail)) = directive(text) else {
            return Ok(());
        };
        if matches!(keyword.as_str(), "proxyjump" | "proxycommand") {
            return self.routing(&keyword, tail, section.active);
        }
        let words = required_words(tail)?;
        match keyword.as_str() {
            "host" => {
                section.active = self.host(&words);
                section.conditional = true;
            }
            "match" => {
                section.active = self.match_section(&words)?;
                section.conditional = !section.active;
            }
            _ if section.active => self.setting(keyword, words, source, section.conditional)?,
            _ => {}
        }
        Ok(())
    }

    fn match_section(&mut self, words: &[String]) -> io::Result<bool> {
        if matches!(words, [condition] if condition.eq_ignore_ascii_case("all")) {
            return Ok(true);
        }
        if self.host.is_none() {
            return Ok(false);
        }
        if self.draft {
            self.omitted.insert("Match".into());
            return Ok(false);
        }
        Err(invalid("SSH Match supports only 'all'"))
    }

    fn routing(&mut self, keyword: &str, tail: &str, active: bool) -> io::Result<()> {
        if !active || self.host.is_none() {
            return Ok(());
        }
        let result = self.options.route(keyword, tail);
        self.previewable(keyword, result)
    }

    fn setting(
        &mut self,
        keyword: String,
        words: Vec<String>,
        source: Source<'_>,
        conditional: bool,
    ) -> io::Result<()> {
        if keyword == "include" {
            return self.include(words, source, conditional);
        }
        if self.host.is_none() {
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
        if let Some(host) = &self.host {
            let active = host_matches(patterns, host);
            if active
                && patterns
                    .iter()
                    .any(|pattern| pattern.eq_ignore_ascii_case(host))
            {
                self.aliases.insert(host.clone());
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
                .map(|p| p.to_ascii_lowercase()),
        );
        true
    }
}

fn host_matches(patterns: &[String], host: &str) -> bool {
    let matches = |pattern: &str| trust::wildcard(pattern.as_bytes(), host.as_bytes());
    patterns.iter().any(|p| !p.starts_with('!') && matches(p))
        && !patterns
            .iter()
            .filter_map(|p| p.strip_prefix('!'))
            .any(matches)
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
pub(super) struct Options(BTreeMap<String, Vec<String>>, Routing);

impl Options {
    pub fn values(&self, key: &str) -> Option<&[String]> {
        self.0.get(key).map(Vec::as_slice)
    }
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values(key).map(|v| v[0].as_str())
    }

    fn apply(&mut self, keyword: String, values: Vec<String>) -> io::Result<()> {
        let keyword = if keyword == "challengeresponseauthentication" {
            "kbdinteractiveauthentication".into()
        } else {
            keyword
        };
        match keyword.as_str() {
            "identityfile" if values.len() == 1 => {
                self.0.entry(keyword).or_default().extend(values)
            }
            "userknownhostsfile" | "globalknownhostsfile" => {
                self.0.entry(keyword).or_insert(values);
            }
            "sendenv"
            | "setenv"
            | "visualhostkey"
            | "loglevel"
            | "xauthlocation"
            | "serveraliveinterval"
            | "serveralivecountmax"
            | "tcpkeepalive"
            | "compression"
            | "gssapiauthentication"
            | "hostbasedauthentication" => {}
            _ if values.len() == 1 => self.single(keyword, values)?,
            _ => return Err(invalid("Unsupported SSH directive or value count")),
        }
        Ok(())
    }

    pub(super) fn suppress_nested_routing(&mut self) {
        self.1 = Routing::Suppressed;
    }

    fn route(&mut self, key: &str, raw: &str) -> io::Result<()> {
        let jump = key == "proxyjump";
        if matches!(self.1, Routing::Claimed | Routing::Suppressed)
            || jump && matches!(self.1, Routing::NoJump)
        {
            return Ok(());
        }
        if raw.eq_ignore_ascii_case("none") {
            self.1 = if jump {
                Routing::NoJump
            } else {
                Routing::Claimed
            };
            return Ok(());
        }
        self.1 = Routing::Claimed;
        if jump {
            let values = required_words(raw)?;
            if values.len() == 1 && !values[0].eq_ignore_ascii_case("none") {
                self.0.insert(key.into(), values);
                return Ok(());
            }
        }
        Err(invalid(&format!(
            "Unsupported SSH routing directive: {key}"
        )))
    }

    fn single(&mut self, key: String, values: Vec<String>) -> io::Result<()> {
        if self.0.contains_key(&key) {
            return Ok(());
        }
        let value = &values[0];
        let supported = match key.as_str() {
            "hostname" | "port" | "user" | "hostkeyalias" | "preferredauthentications" => true,
            "stricthostkeychecking" => matches!(value.as_str(), "yes" | "ask"),
            "identitiesonly"
            | "pubkeyauthentication"
            | "passwordauthentication"
            | "kbdinteractiveauthentication"
            | "hashknownhosts" => matches!(value.as_str(), "yes" | "no"),
            "identityagent" | "remotecommand" | "controlpath" => value == "none",
            "canonicalizehostname"
            | "forwardagent"
            | "forwardx11"
            | "batchmode"
            | "checkhostip"
            | "updatehostkeys"
            | "requesttty"
            | "gssapidelegatecredentials" => value == "no",
            "ciphers" | "kexalgorithms" | "macs" => true,
            _ => false,
        };
        if !supported {
            return Err(invalid(&format!(
                "Unsupported SSH directive or setting: {key}"
            )));
        }
        self.0.insert(key, values);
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

fn words(input: &str) -> io::Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = None;
    let mut quote = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' if quote.is_none() => break,
            '"' | '\'' => quote_character(ch, &mut word, &mut quote),
            '\\' if chars.peek().is_some_and(|&ch| escapable(ch)) => {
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
    ch.is_ascii_whitespace() && quote.is_none()
}

fn escapable(ch: char) -> bool {
    matches!(ch, '\\' | '"' | '\'' | '#') || ch.is_whitespace()
}

fn quote_character(ch: char, word: &mut Option<String>, quote: &mut Option<char>) {
    let word = word.get_or_insert_with(String::new);
    match quote {
        None => *quote = Some(ch),
        Some(active) if *active == ch => *quote = None,
        _ => word.push(ch),
    }
}
