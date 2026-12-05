use std::io;

pub(crate) fn excludes_file(text: &[u8]) -> io::Result<Option<Vec<u8>>> {
    let mut core = false;
    let mut found = None;
    let mut lines = text
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(text)
        .split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    while let Some(line) = lines.next() {
        let line = line.trim_ascii_start();
        if line.starts_with(b"[") {
            core = line
                .split(|&byte| byte == b']')
                .next()
                .is_some_and(|section| {
                    section.eq_ignore_ascii_case(b"[core") && line.contains(&b']')
                });
        } else if core && let Some(value) = excludes_value(line) {
            let path = value
                .strip_prefix(b"=")
                .and_then(|text| config_value(text, &mut lines))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid Git core.excludesFile value",
                    )
                })?;
            found = Some(path);
        }
    }
    Ok(found)
}

fn excludes_value(line: &[u8]) -> Option<&[u8]> {
    let key_end = line
        .iter()
        .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'=' | b'#' | b';'))
        .unwrap_or(line.len());
    line[..key_end]
        .eq_ignore_ascii_case(b"excludesfile")
        .then(|| line[key_end..].trim_ascii_start())
}

fn config_value<'a>(text: &'a [u8], lines: &mut impl Iterator<Item = &'a [u8]>) -> Option<Vec<u8>> {
    let mut value = Vec::new();
    let mut quoted = false;
    let mut end = 0;
    let mut bytes = text.trim_ascii_start().iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                quoted = !quoted;
                continue;
            }
            b'#' | b';' if !quoted => break,
            b'\\' => {
                if let Some(byte) = bytes.next() {
                    value.push(escaped(byte)?);
                } else {
                    bytes = lines.next().unwrap_or_default().iter().copied();
                    continue;
                }
            }
            byte => value.push(byte),
        }
        if quoted || !byte.is_ascii_whitespace() {
            end = value.len();
        }
    }
    value.truncate(end);
    (!quoted).then_some(value).filter(|path| !path.contains(&0))
}

fn escaped(byte: u8) -> Option<u8> {
    match byte {
        b't' => Some(b'\t'),
        b'n' => Some(b'\n'),
        b'b' => Some(8),
        b'"' | b'\\' => Some(byte),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_last_global_core_excludes_file() {
        let data = "[core]\n excludesFile = old\n[other]\n excludesFile = ignored\n[CORE]\n ExcludesFile = \"~/with space\"";
        assert_eq!(
            excludes_file(data.as_bytes()).unwrap().as_deref(),
            Some(&b"~/with space"[..])
        );
        assert_eq!(
            excludes_file(b"[other]\n excludesFile = ignored").unwrap(),
            None
        );
    }

    #[test]
    fn core_path_can_contain_spaces_comments_and_escapes() {
        let data =
            "[core]  # common settings\nexcludesFile = \"some # path\\\\with spaces\" ; comment";
        assert_eq!(
            excludes_file(data.as_bytes()).unwrap().as_deref(),
            Some(&b"some # path\\with spaces"[..])
        );
        assert!(excludes_file(b"[core]\n excludesfile = \"unfinished").is_err());
        assert!(excludes_file(b"[core]\n excludesfile = \\q").is_err());
    }

    #[test]
    fn config_escape_sequences_preserve_control_bytes_but_reject_nul() {
        assert_eq!(
            excludes_file(b"[core]\n excludesFile = \"a\\tb\\nc\\bd\\\"e\"")
                .unwrap()
                .as_deref(),
            Some(&b"a\tb\nc\x08d\"e"[..])
        );
        assert!(excludes_file(b"[core]\n excludesFile = a\0b").is_err());
    }

    #[test]
    fn excludes_values_distinguish_empty_missing_and_continued_paths() {
        assert!(excludes_file(b"[core]\nexcludesFile # no value").is_err());
        assert_eq!(
            excludes_file(b"[core]\nexcludesFile = ").unwrap(),
            Some(vec![])
        );
        assert_eq!(
            excludes_file(b"[core]\r\nexcludesFile = relative\\\r\n  path").unwrap(),
            Some(b"relative  path".to_vec())
        );
    }
}
