use super::{Format, SourceIdentity};
use crate::{app::NavigationTarget, ssh::endpoint::Endpoint};
use russh_sftp::protocol::SftpString;
use std::path::{Component, Path, PathBuf};

/// Lexical native relative paths; incomparable volumes never become absolute fallbacks.
pub fn relative(target: &Path, base: &Path) -> Result<PathBuf, String> {
    let target = components(target)?;
    let base = components(base)?;
    let common = common_prefix(&target, &base, |a, b| equivalent(*a, *b));
    if common == 0 || contains_root(&target[common..]) || contains_root(&base[common..]) {
        return Err("Relative paths require comparable native roots or volumes".into());
    }
    let mut result = PathBuf::new();
    for part in relative_steps(&target, &base, common, Component::ParentDir) {
        result.push(part.as_os_str());
    }
    if result.as_os_str().is_empty() {
        result.push(".");
    }
    Ok(result)
}

fn common_prefix<T>(target: &[T], base: &[T], equivalent: impl Fn(&T, &T) -> bool) -> usize {
    target
        .iter()
        .zip(base)
        .take_while(|(a, b)| equivalent(a, b))
        .count()
}

fn relative_steps<'a, T: Copy + 'a>(
    target: &'a [T],
    base: &[T],
    common: usize,
    parent: T,
) -> impl Iterator<Item = T> + 'a {
    std::iter::repeat_n(parent, base.len() - common).chain(target[common..].iter().copied())
}

pub(super) fn relative_sftp(target: &[u8], base: &[u8]) -> Result<Vec<u8>, String> {
    let target = sftp_components(target)?;
    let base = sftp_components(base)?;
    let common = common_prefix(&target, &base, |a, b| a == b);
    let steps: Vec<_> = relative_steps(&target, &base, common, b"..").collect();
    Ok(if steps.is_empty() {
        b".".to_vec()
    } else {
        steps.join(&b'/')
    })
}

fn sftp_components(path: &[u8]) -> Result<Vec<&[u8]>, String> {
    if !path.starts_with(b"/") {
        return Err("The SSH server did not provide an absolute path".into());
    }
    let mut result = Vec::new();
    for component in path.split(|byte| *byte == b'/') {
        match component {
            b"" | b"." => {}
            b".." => {
                result.pop();
            }
            _ => result.push(component),
        }
    }
    Ok(result)
}

fn contains_root(parts: &[Component<'_>]) -> bool {
    parts
        .iter()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
}

fn components(path: &Path) -> Result<Vec<Component<'_>>, String> {
    if !path.is_absolute() {
        return Err("Clipboard paths require an absolute local reference".into());
    }
    let mut result = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(result.last(), Some(Component::Normal(_))) => {
                result.pop();
            }
            Component::ParentDir => {}
            _ => result.push(part),
        }
    }
    Ok(result)
}

fn equivalent(a: Component<'_>, b: Component<'_>) -> bool {
    #[cfg(windows)]
    if matches!((a, b), (Component::Prefix(_), Component::Prefix(_))) {
        return a
            .as_os_str()
            .as_encoded_bytes()
            .eq_ignore_ascii_case(b.as_os_str().as_encoded_bytes());
    }
    a == b
}

pub(super) fn text(
    identity: &SourceIdentity,
    format: Format,
    base: Option<&Path>,
) -> Result<String, String> {
    let SourceIdentity::Local(entry) = identity;
    let path = match format {
        Format::Name => PathBuf::from(
            entry
                .local_path()
                .file_name()
                .unwrap_or(entry.local_path().as_os_str()),
        ),
        Format::Full => entry.local_path().clone(),
        Format::Relative => relative(
            entry.local_path(),
            base.ok_or("Relative reference is unavailable")?,
        )?,
        Format::SftpUrl => return Err("SFTP URL is available in SSH panes".into()),
    };
    literal(path.to_str())
}

fn literal(text: Option<&str>) -> Result<String, String> {
    let text =
        text.ok_or("Path is not valid Unicode; a text clipboard cannot copy it losslessly")?;
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("Path contains a control character or line break; copy a different text representation outside TFM".into());
    }
    Ok(text.into())
}

#[derive(Debug)]
pub(super) enum RemoteFormat {
    Name,
    Full,
    Relative(SftpString),
    Url(Endpoint),
}

impl RemoteFormat {
    pub(super) fn capture(
        format: Format,
        endpoint: Option<Endpoint>,
        base: Option<NavigationTarget>,
    ) -> Result<Self, String> {
        Ok(match format {
            Format::Name => Self::Name,
            Format::Full => Self::Full,
            Format::SftpUrl => Self::Url(endpoint.ok_or("SSH endpoint is unavailable")?),
            Format::Relative => match base {
                Some(NavigationTarget::Sftp(path)) => Self::Relative(path),
                _ => return Err("SSH relative base is unavailable".into()),
            },
        })
    }

    pub(super) fn text(&self, path: &[u8]) -> Result<String, String> {
        if !matches!(self, Self::Name) && !path.starts_with(b"/") {
            return Err("The SSH server did not provide an absolute path".into());
        }
        match self {
            Self::Name => literal(std::str::from_utf8(path).ok()),
            Self::Full => remote_literal(path),
            Self::Relative(base) => remote_literal(&relative_sftp(path, base.as_bytes())?),
            Self::Url(endpoint) => Ok(sftp_url(path, endpoint)),
        }
    }
}

fn remote_literal(path: &[u8]) -> Result<String, String> {
    literal(std::str::from_utf8(path).ok()).map_err(|_| {
        "SSH path cannot be copied losslessly as plain text. Choose u (SFTP URL) to preserve its bytes.".into()
    })
}

pub(crate) fn sftp_url(path: &[u8], endpoint: &Endpoint) -> String {
    use std::fmt::Write;
    let host = if endpoint.host.contains(':') {
        format!("[{}]", endpoint.host)
    } else {
        endpoint.host.clone()
    };
    let mut text = String::from("sftp://");
    uri_append(&mut text, endpoint.user.as_bytes(), false);
    write!(text, "@{host}:{}", endpoint.port).expect("write to string");
    uri_append(&mut text, path, true);
    text
}

fn uri_append(text: &mut String, bytes: &[u8], slash: bool) {
    use std::fmt::Write;
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || (slash && byte == b'/') {
            text.push(char::from(byte));
        } else {
            write!(text, "%{byte:02X}").expect("write to string");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_with_line_breaks_require_the_url_format() {
        let endpoint = Endpoint::parse("user@host").unwrap();
        let path = b"/line\nbreak";
        assert!(
            RemoteFormat::Full
                .text(path)
                .unwrap_err()
                .contains("Choose u (SFTP URL)")
        );
        assert_eq!(
            RemoteFormat::Url(endpoint).text(path).unwrap(),
            "sftp://user@host:22/line%0Abreak"
        );
    }

    #[test]
    fn sftp_relative_components_use_exact_bytes_and_slashes() {
        assert_eq!(
            relative_sftp(b"/home-\xff/./Case/a\\\xfe", b"/home-\xff/case/sub/..").unwrap(),
            b"../Case/a\\\xfe"
        );
        assert_eq!(relative_sftp(b"/../../", b"/").unwrap(), b".");
        assert_eq!(relative_sftp(b"/x", b"/").unwrap(), b"x");
        assert!(relative_sftp(b"relative", b"/").is_err());
        assert!(relative_sftp(b"/", b"relative").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_native_spelling_is_rejected_in_every_text_format() {
        use std::os::unix::ffi::OsStringExt;
        let root = tempfile::tempdir().unwrap();
        let mut entry = crate::fs::inspect(root.path());
        entry.path = Some(
            root.path()
                .join(std::ffi::OsString::from_vec(vec![b'x', 0xff])),
        );
        let source = SourceIdentity::Local(entry);
        for format in [Format::Name, Format::Relative, Format::Full] {
            assert!(
                text(&source, format, Some(root.path()))
                    .unwrap_err()
                    .contains("Unicode")
            );
        }
    }

    #[test]
    fn filesystem_roots_have_nonempty_native_name_text() {
        let root = tempfile::tempdir().unwrap();
        let mut entry = crate::fs::inspect(root.path());
        for path in if cfg!(windows) {
            vec![r"C:\", r"\\server\share\", r"\\?\C:\"]
        } else {
            vec!["/"]
        } {
            entry.path = Some(path.into());
            let output = text(&SourceIdentity::Local(entry.clone()), Format::Name, None).unwrap();
            assert_eq!(output, path);
        }
    }
}
