//! Compile remote Git rules with the same glob compiler as `ignore`, but match bytes.
use globset::GlobBuilder;
use ignore::Match;
use regex::bytes::{RegexSet, RegexSetBuilder};
use std::io;

pub(crate) struct Patterns {
    set: RegexSet,
    rules: Vec<Rule>,
}

struct Rule {
    directory: bool,
    negated: bool,
}

impl Patterns {
    pub(crate) fn compile(text: &str) -> io::Result<Self> {
        let mut regexes = Vec::new();
        let mut rules = Vec::new();
        for (glob, rule) in text
            .trim_start_matches('\u{feff}')
            .lines()
            .filter_map(pattern)
        {
            let glob = GlobBuilder::new(&glob)
                .literal_separator(true)
                .backslash_escape(true)
                .allow_unclosed_class(true)
                .build()
                .map_err(io::Error::other)?;
            regexes.push(glob.regex().to_owned());
            rules.push(rule);
        }
        let set = RegexSetBuilder::new(regexes)
            .dot_matches_new_line(true)
            .size_limit(512 * 1024)
            .dfa_size_limit(128 * 1024)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self { set, rules })
    }

    pub(crate) fn matched(&self, relative: &[u8], is_directory: bool) -> Match<()> {
        let matches = self.set.matches(relative);
        matches
            .iter()
            .rfind(|i| is_directory || !self.rules[*i].directory)
            .map_or(Match::None, |i| {
                if self.rules[i].negated {
                    Match::Whitelist(())
                } else {
                    Match::Ignore(())
                }
            })
    }
}

fn pattern(line: &str) -> Option<(String, Rule)> {
    if line.starts_with('#') {
        return None;
    }
    let line = if line.ends_with("\\ ") {
        line
    } else {
        line.trim_end()
    };
    let unprefixed = line.strip_prefix('!');
    let negate = unprefixed.is_some();
    let line = unprefixed.unwrap_or(line);
    let body = line.strip_prefix('/').unwrap_or(line);
    let directory = body.ends_with('/');
    let body = body.strip_suffix('/').unwrap_or(body);
    if body.is_empty() {
        return None;
    }
    let prefix = if line.starts_with('/') || body.contains('/') {
        ""
    } else {
        "**/"
    };
    let suffix = if body.ends_with("/**") { "/*" } else { "" };
    let body = if directory {
        body.strip_suffix('\\').unwrap_or(body)
    } else {
        body
    };
    Some((
        format!("{prefix}{body}{suffix}"),
        Rule {
            directory,
            negated: negate,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_byte_names_without_treating_backslash_as_a_separator() {
        let rules = Patterns::compile("byte-?.log\n/path/*.txt\n/path/*/nested\n").unwrap();
        assert!(rules.matched(b"byte-\xff.log", false).is_ignore());
        assert!(!rules.matched(b"byte-\xef\xbf\xbd.log", false).is_ignore());
        assert!(rules.matched(b"path/a\\b.txt", false).is_ignore());
        assert!(!rules.matched(b"path/a\\nested", false).is_ignore());
    }

    #[test]
    fn agrees_with_the_local_engine_on_rule_priority_anchoring_and_escaping() {
        use ignore::gitignore::GitignoreBuilder;
        let input =
            "# comment\n\n/tmp/\n*.log\n!important.log\nbase/**\n\\#keep\n\\!keep\nspace\\ \n";
        let rules = Patterns::compile(input).unwrap();
        let mut local = GitignoreBuilder::new(".");
        for line in input.lines() {
            local.add_line(None, line).unwrap();
        }
        let local = local.build().unwrap();
        for (path, dir) in [
            ("tmp", true),
            ("tmp", false),
            ("other/tmp", true),
            ("nested/error.log", false),
            ("nested/important.log", false),
            ("base", true),
            ("base/deep/file", false),
            ("nested/#keep", false),
            ("!keep", false),
            ("space ", false),
            ("space", false),
        ] {
            let native = local.matched(path, dir);
            let remote = rules.matched(path.as_bytes(), dir);
            assert_eq!(native.is_ignore(), remote.is_ignore(), "{path}");
            assert_eq!(native.is_whitelist(), remote.is_whitelist(), "{path}");
        }
    }
}
