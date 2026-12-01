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
            b'\\' => value.push(match bytes.next()? {
                b't' => b'\t',
                b'n' => b'\n',
                b'b' => 8,
                byte @ (b'"' | b'\\') => byte,
                _ => return None,
            }),
            byte => value.push(byte),
        }
        if quoted || !byte.is_ascii_whitespace() {
            end = value.len();
        }
    }
    value.truncate(end);
    (!quoted && !value.contains(&0)).then_some(value)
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
}
