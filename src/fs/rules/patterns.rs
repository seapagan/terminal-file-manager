//! Compile Git wildcards into one byte regex set per rule source.
use regex::bytes::{RegexSet, RegexSetBuilder};
use std::{fmt::Write, io};

mod class;

pub(crate) struct Patterns {
    set: RegexSet,
    rules: Vec<Rule>,
}

struct Rule {
    directory: bool,
    negated: bool,
}

impl Patterns {
    pub(crate) fn compile(bytes: &[u8], limit: usize) -> io::Result<Self> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let (regexes, rules): (Vec<_>, Vec<_>) = bytes
            .split_inclusive(|&byte| byte == b'\n')
            .filter_map(rule)
            .unzip();
        let set = RegexSetBuilder::new(regexes)
            .unicode(false)
            .dot_matches_new_line(true)
            .size_limit(limit)
            .dfa_size_limit(128 * 1024)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self { set, rules })
    }

    pub(super) fn matched(&self, relative: &[u8], is_directory: bool) -> Option<bool> {
        self.set
            .matches(relative)
            .iter()
            .rfind(|&i| is_directory || !self.rules[i].directory)
            .map(|i| !self.rules[i].negated)
    }
}

fn rule(line: &[u8]) -> Option<(String, Rule)> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let line = line.split(|&byte| byte == 0).next()?;
    if line.starts_with(b"#") {
        return None;
    }
    let line = trim_spaces(line);
    let negated = line.starts_with(b"!");
    let body = line.strip_prefix(b"!").unwrap_or(line);
    let directory = body.ends_with(b"/");
    let body = body.strip_suffix(b"/").unwrap_or(body);
    let anchored = body.contains(&b'/');
    let body = body.strip_prefix(b"/").unwrap_or(body);
    if body.is_empty() {
        return None;
    }
    Some((wildcard(body, anchored)?, Rule { directory, negated }))
}

fn trim_spaces(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && line[end - 1] == b' ' {
        let escapes = line[..end - 1]
            .iter()
            .rev()
            .take_while(|&&byte| byte == b'\\')
            .count();
        if escapes % 2 != 0 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

fn wildcard(mut tail: &[u8], anchored: bool) -> Option<String> {
    let mut regex = String::from(if anchored { r"\A" } else { r"\A(?:.*/)?" });
    let mut component_start = true;
    while let Some((&byte, rest)) = tail.split_first() {
        tail = append_token(&mut regex, byte, rest, component_start, anchored)?;
        component_start =
            rest.len() > tail.len() && rest[rest.len() - tail.len() - 1] == b'/' || byte == b'/';
    }
    regex.push_str(r"\z");
    Some(regex)
}

fn append_token<'a>(
    regex: &mut String,
    byte: u8,
    rest: &'a [u8],
    component_start: bool,
    anchored: bool,
) -> Option<&'a [u8]> {
    match byte {
        b'\\' => {
            let (&escaped, rest) = rest.split_first()?;
            literal(regex, escaped);
            Some(rest)
        }
        b'*' => Some(stars(regex, rest, component_start, anchored)),
        b'?' => {
            regex.push_str("[^/]");
            Some(rest)
        }
        b'[' => class::append(regex, rest),
        byte => {
            literal(regex, byte);
            Some(rest)
        }
    }
}

fn stars<'a>(out: &mut String, rest: &'a [u8], component_start: bool, anchored: bool) -> &'a [u8] {
    let count = rest.iter().take_while(|&&byte| byte == b'*').count();
    let tail = &rest[count..];
    if !anchored {
        out.push_str("[^/]*");
    } else if tail.len() < rest.len() && component_start {
        if let Some(next) = tail.strip_prefix(b"/") {
            out.push_str("(?:.*/)?");
            return next;
        }
        out.push_str(if tail.is_empty() || tail.starts_with(b"\\/") {
            ".*"
        } else {
            "[^/]*"
        });
    } else {
        out.push_str("[^/]*");
    }
    tail
}

fn literal(out: &mut String, byte: u8) {
    if byte.is_ascii_alphanumeric() || b"/_- ".contains(&byte) {
        out.push(char::from(byte));
    } else {
        write!(out, r"\x{byte:02x}").expect("writing to String");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_byte_names_without_treating_backslash_as_a_separator() {
        let rules = Patterns::compile(
            b"byte-?.log\n/path/*.txt\n/path/*/nested\nraw-\xff\n",
            1 << 19,
        )
        .unwrap();
        assert_eq!(rules.matched(b"byte-\xff.log", false), Some(true));
        assert_eq!(rules.matched(b"byte-\xef\xbf\xbd.log", false), None);
        assert_eq!(rules.matched(b"path/a\\b.txt", false), Some(true));
        assert_eq!(rules.matched(b"path/a\\nested", false), None);
        assert_eq!(rules.matched(b"raw-\xff", false), Some(true));
    }

    #[test]
    fn rule_priority_anchoring_and_escaping_use_git_semantics() {
        let input = b"\xef\xbb\xbf# comment\r\n\r\n/tmp/\n*.log\n!important.log\nbase/**\n\\#keep\n\\!keep\nspace\\ \n";
        let rules = Patterns::compile(input, 1 << 19).unwrap();
        for (name, dir, expected) in [
            ("tmp", true, Some(true)),
            ("tmp", false, None),
            ("other/tmp", true, None),
            ("nested/error.log", false, Some(true)),
            ("nested/important.log", false, Some(false)),
            ("base", true, None),
            ("base/deep/file", false, Some(true)),
            ("nested/#keep", false, Some(true)),
            ("!keep", false, Some(true)),
            ("space ", false, Some(true)),
            ("space", false, None),
        ] {
            assert_eq!(rules.matched(name.as_bytes(), dir), expected, "{name}");
        }
    }
}
