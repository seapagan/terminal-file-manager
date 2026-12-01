pub(crate) fn excludes_file(text: &[u8]) -> Option<Vec<u8>> {
    let mut core = false;
    let mut found = None;
    for line in text.split(|&byte| byte == b'\n').map(<[u8]>::trim_ascii) {
        if line.starts_with(b"[") {
            core = line
                .split(|&byte| byte == b']')
                .next()
                .is_some_and(|section| {
                    section.eq_ignore_ascii_case(b"[core") && line.contains(&b']')
                });
        } else if core
            && let Some(split) = line.iter().position(|&byte| byte == b'=')
            && line[..split]
                .trim_ascii_end()
                .eq_ignore_ascii_case(b"excludesfile")
        {
            found = Some(config_value(&line[split + 1..])?);
        }
    }
    found.filter(|value| !value.is_empty())
}

fn config_value(text: &[u8]) -> Option<Vec<u8>> {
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
            b'\\' => value.push(escaped(bytes.next()?)?),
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
            excludes_file(data.as_bytes()).as_deref(),
            Some(&b"~/with space"[..])
        );
        assert_eq!(excludes_file(b"[other]\n excludesFile = ignored"), None);
    }

    #[test]
    fn core_path_can_contain_spaces_comments_and_escapes() {
        let data =
            "[core]  # common settings\nexcludesFile = \"some # path\\\\with spaces\" ; comment";
        assert_eq!(
            excludes_file(data.as_bytes()).as_deref(),
            Some(&b"some # path\\with spaces"[..])
        );
        assert_eq!(excludes_file(b"[core]\n excludesfile = \"unfinished"), None);
        assert_eq!(excludes_file(b"[core]\n excludesfile = \\q"), None);
    }

    #[test]
    fn config_escape_sequences_preserve_control_bytes_but_reject_nul() {
        assert_eq!(
            excludes_file(b"[core]\n excludesFile = \"a\\tb\\nc\\bd\\\"e\"").as_deref(),
            Some(&b"a\tb\nc\x08d\"e"[..])
        );
        assert_eq!(excludes_file(b"[core]\n excludesFile = a\0b"), None);
    }
}
