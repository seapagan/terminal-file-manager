//! Ancestor targets never round-trip through displayed text.
use crate::app::{NavigationTarget, Pane};
use russh_sftp::protocol::SftpString;
use std::path::{Path, PathBuf};

/// A displayed slice and its exact native navigation target.
#[derive(Clone, Debug)]
pub struct PathSegment<T = PathBuf> {
    pub text: String,
    pub path: T,
}

impl NavigationTarget {
    pub(crate) fn directory(pane: &Pane) -> Self {
        pane.remote_path().map_or_else(
            || Self::Native(pane.local_path().clone()),
            |path| Self::Sftp(path.into()),
        )
    }

    pub(crate) fn matches_directory(&self, pane: &Pane) -> bool {
        match self {
            Self::Native(path) => pane.native_path() == Some(path),
            Self::Sftp(path) => pane.remote_path() == Some(path.as_bytes()),
        }
    }

    pub(crate) fn matches_parent(&self, pane: &Pane) -> bool {
        match self {
            Self::Native(path) => {
                pane.native_path().and_then(|p| p.parent()) == Some(path.as_path())
            }
            Self::Sftp(path) => pane.remote_path().and_then(remote_parent) == Some(path.as_bytes()),
        }
    }

    pub(crate) fn segments(&self) -> Vec<PathSegment<Self>> {
        match self {
            Self::Native(path) => path_segments(path)
                .into_iter()
                .map(|segment| PathSegment {
                    text: segment.text,
                    path: Self::Native(segment.path),
                })
                .collect(),
            Self::Sftp(path) => remote_segments(path.as_bytes()),
        }
    }
}

fn remote_segments(path: &[u8]) -> Vec<PathSegment<NavigationTarget>> {
    let mut ancestors = Vec::new();
    let mut current = Some(path);
    while let Some(path) = current {
        ancestors.push(path);
        current = remote_parent(path);
    }
    ancestors.reverse();
    let mut previous = 0;
    ancestors
        .into_iter()
        .map(|path| {
            let text = crate::ui::clean(&String::from_utf8_lossy(&path[previous..]));
            previous = path.len();
            PathSegment {
                text,
                path: NavigationTarget::Sftp(SftpString::from(path)),
            }
        })
        .collect()
}

// The server uses slash-delimited bytes regardless of the client's native path rules.
pub(crate) fn remote_parent(path: &[u8]) -> Option<&[u8]> {
    let end = path.iter().rposition(|byte| *byte != b'/')? + 1;
    let slash = path[..end].iter().rposition(|byte| *byte == b'/')?;
    Some(&path[..slash.max(1)])
}

/// Lexical ancestry preserves symlinks and native non-Unicode spelling.
pub fn path_segments(path: &Path) -> Vec<PathSegment> {
    let mut ancestors = path
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect::<Vec<_>>();
    ancestors.reverse();
    let mut previous = 0;
    ancestors
        .into_iter()
        .map(|ancestor| {
            let display = crate::ui::clean(&ancestor.to_string_lossy());
            let text = display[previous..].to_owned();
            previous = display.len();
            PathSegment {
                text,
                path: ancestor.into(),
            }
        })
        .collect()
}

/// Session-only full-path picker, bound to the pane/path that opened it.
#[derive(Clone, Debug)]
pub struct PathPicker {
    pub pane: usize,
    pub path: NavigationTarget,
    pub selected: usize,
    pub scroll: usize,
}
