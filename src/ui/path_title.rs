//! Width-aware presentation only; native paths never leave the pane model.
use crate::app::NavigationTarget;
use std::{
    borrow::Cow,
    path::{Component, Path},
};

use ratatui::{style::Style, text::Line};

pub(super) fn header_parts(
    pane: &crate::app::Pane,
    active: bool,
    width: u16,
) -> (&'static str, u16, &'static str) {
    let marker = match (active, pane.is_remote()) {
        (true, true) => "> SSH read-only ",
        (false, true) => "  SSH read-only ",
        (true, false) => "> ",
        (false, false) => "  ",
    };
    let suffix = if pane.pending.is_some() || (pane.is_remote() && pane.listing) {
        " [loading]"
    } else {
        pane.ssh_link().map_or("", crate::app::Link::suffix)
    };
    if marker.len() + suffix.len() > usize::from(width) {
        let available = usize::from(width);
        if !suffix.is_empty() && suffix != " [loading]" {
            let label = suffix.trim_start();
            return ("", 0, &label[..available.min(label.len())]);
        }
        return (&marker[..available.min(marker.len())], 0, "");
    }
    (marker, width - (marker.len() + suffix.len()) as u16, suffix)
}

pub(super) fn title(pane: &crate::app::Pane, active: bool, width: u16) -> String {
    let (marker, available, suffix) = header_parts(pane, active, width);
    let path = measured(&NavigationTarget::directory(pane), available).0;
    format!("{marker}{path}{suffix}")
}

pub(super) fn shorten(path: &Path, width: usize) -> String {
    shortened(path, width).0
}

/// Display bytes before/after the omitted interval map back to native segments.
pub(super) fn shortened(path: &Path, width: usize) -> (String, usize, usize) {
    let raw = path.to_string_lossy();
    let full = super::clean(&raw);
    fit(full, width, || components(path, &raw))
}

pub(super) fn measured(path: &NavigationTarget, width: u16) -> (String, usize, usize) {
    match path {
        NavigationTarget::Native(path) => shortened(path, usize::from(width)),
        NavigationTarget::Sftp(path) => {
            let raw = String::from_utf8_lossy(path.as_bytes());
            fit(super::clean(&raw), usize::from(width), || {
                split_components(&raw, 0, '/', |c| c == '/')
            })
        }
    }
}

pub(super) fn display(path: &NavigationTarget) -> Cow<'_, str> {
    match path {
        NavigationTarget::Native(path) => path.to_string_lossy(),
        NavigationTarget::Sftp(path) => String::from_utf8_lossy(path.as_bytes()),
    }
}

fn fit(
    full: String,
    width: usize,
    components: impl FnOnce() -> (String, Vec<String>, char),
) -> (String, usize, usize) {
    if cells(&full) <= width {
        return (full.clone(), full.len(), full.len());
    }
    let (anchor, parts, separator) = components();
    let Some(last) = parts.last() else {
        return tail_map(&full, &full, width);
    };
    if parts.len() < 2 || cells(last) + 2 > width {
        return tail_map(&full, last, width);
    }
    let anchor = if cells(&anchor) + cells(last) + 2 <= width {
        anchor
    } else {
        String::new()
    };
    let remaining = width - cells(&anchor) - cells(last) - 2;
    let (start, end) = retained_ends(&parts, remaining);
    let leading = format!("{anchor}{}", parts[..start].concat());
    let ending = parts[end..].concat();
    (
        format!("{leading}…{separator}{ending}"),
        leading.len(),
        full.len() - ending.len(),
    )
}

fn tail_map(full: &str, last: &str, width: usize) -> (String, usize, usize) {
    let shown = tail(last, width);
    let ending = shown.strip_prefix('…').unwrap_or(&shown);
    let start = full.len() - ending.len();
    (shown, 0, start)
}

/// Comparison labels retain both endpoints when an entire final component cannot fit.
pub(super) fn comparison(path: &Path, width: u16) -> String {
    let shown = shorten(path, usize::from(width));
    if width < 12 || !shown.starts_with('…') {
        return shown;
    }
    let full = super::clean(&path.to_string_lossy());
    if cells(&full) <= usize::from(width) {
        return shown;
    }
    let (_, parts, _) = components(path, &path.to_string_lossy());
    let ending = parts.last().map_or(0, |part| cells(part) + 1);
    let width = usize::from(width);
    let tail_width = if ending <= width * 2 / 3 {
        ending.max(width / 2)
    } else {
        width / 2
    };
    let mut leading = super::modal::truncate(&full, (width - tail_width + 1) as u16);
    leading.pop(); // Remove only the ellipsis inserted by truncate.
    format!("{leading}{}", tail(&full, tail_width))
}

fn retained_ends(parts: &[String], mut remaining: usize) -> (usize, usize) {
    let widths = parts.iter().map(|part| cells(part)).collect::<Vec<_>>();
    let mut start = 0;
    let mut end = parts.len() - 1;
    while start + 1 < end {
        // Balance complete components, counting the final directory; prefer the start on ties.
        let choices = if start <= parts.len() - end {
            [(start, true), (end - 1, false)]
        } else {
            [(end - 1, false), (start, true)]
        };
        let Some((index, leading)) = choices
            .into_iter()
            .find(|(index, _)| widths[*index] <= remaining)
        else {
            break;
        };
        remaining -= widths[index];
        if leading {
            start += 1;
        } else {
            end -= 1;
        }
    }
    (start, end)
}

fn components(path: &Path, raw: &str) -> (String, Vec<String>, char) {
    // Use native prefix semantics, then retain the original separators and trailing spelling.
    let prefix = match path.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().len(),
        _ => 0,
    };
    let verbatim =
        matches!(path.components().next(), Some(Component::Prefix(p)) if p.kind().is_verbatim());
    let is_separator = |c| {
        if verbatim {
            c == '\\'
        } else {
            std::path::is_separator(c)
        }
    };
    split_components(raw, prefix, std::path::MAIN_SEPARATOR, is_separator)
}

fn split_components(
    raw: &str,
    prefix: usize,
    mut separator: char,
    is_separator: impl Fn(char) -> bool,
) -> (String, Vec<String>, char) {
    let root = prefix
        + raw[prefix..]
            .chars()
            .take_while(|c| is_separator(*c))
            .map(char::len_utf8)
            .sum::<usize>();
    let mut starts = Vec::new();
    let mut boundary = true;
    for (offset, c) in raw[root..].char_indices() {
        if is_separator(c) {
            separator = c;
            boundary = true;
        } else {
            if boundary {
                starts.push(root + offset);
            }
            boundary = false;
        }
    }
    starts.push(raw.len());
    let parts = starts
        .windows(2)
        .map(|pair| super::clean(&raw[pair[0]..pair[1]]))
        .collect();
    (super::clean(&raw[..root]), parts, separator)
}

fn cells(text: &str) -> usize {
    Line::raw(text).width()
}

fn tail(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let line = Line::raw(text);
    let graphemes = line.styled_graphemes(Style::default()).collect::<Vec<_>>();
    let mut used = 1;
    let mut start = graphemes.len();
    for grapheme in graphemes.iter().rev() {
        let length = cells(grapheme.symbol);
        if used + length > width {
            break;
        }
        used += length;
        start -= 1;
    }
    let mut result = String::from("…");
    for grapheme in &graphemes[start..] {
        result.push_str(grapheme.symbol);
    }
    result
}
