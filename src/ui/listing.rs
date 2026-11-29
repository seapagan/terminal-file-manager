use super::clean;
mod focus;
use crate::{
    app::{App, IgnoreMode, Pane},
    color::{Role, Theme},
    fs::{Entry, EntryKind},
    input::Action,
};
pub(super) use focus::surfaces as mute_browser_surfaces;
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Cell, Paragraph, Row, Table},
};

pub(super) fn render(
    frame: &mut Frame,
    app: &App,
    id: usize,
    geometry: &super::Geometry,
    theme: &Theme,
    preserve: Option<&dyn Fn(&Entry) -> bool>,
) {
    let pane = &app.panes[id];
    let area = geometry.panes[id].expect("visible pane");
    let block = pane_block(app, pane, id == app.active, theme, area.width);
    let inner = block.inner(area);
    let title = super::path_title::title(pane, id == app.active, inner.width);
    frame.render_widget(block.title(title), area);
    super::path_navigation::render(frame, app, theme, &geometry.path_controls, id);
    let summary = super::summary::lines(
        pane.visible.len(),
        geometry.selection_counts[id],
        inner.width,
        theme,
    );
    let rows_area = Rect {
        height: inner.height.saturating_sub(summary.len() as u16 + 1),
        ..inner
    };
    render_rows(frame, pane, rows_area, theme, id == app.active, app.now);
    render_summary(frame, summary, inner);
    render_status(frame, pane, inner, theme);
    focus::dim(frame, pane, area, rows_area, theme, preserve);
}

pub(super) fn border_role(pane: &Pane, active: bool) -> Role {
    match (active, pane.is_remote()) {
        (true, true) => Role::SshPaneBorder,
        (true, false) => Role::Header,
        (false, _) => Role::InactivePaneBorder,
    }
}

fn pane_block(app: &App, pane: &Pane, active: bool, theme: &Theme, width: u16) -> Block<'static> {
    let border = theme.style(border_role(pane, active));
    let block = Block::default()
        .style(theme.style(if active {
            Role::ActivePane
        } else {
            Role::Normal
        }))
        .borders(Borders::ALL)
        .border_style(border);
    if pane.is_remote() {
        let key = app.shortcut(Action::ConnectSsh, "Alt+s");
        block
            .border_type(BorderType::Double)
            .title_bottom(Line::styled(
                ssh_footer(pane.ssh_endpoint(), key, width.saturating_sub(2)),
                border,
            ))
    } else {
        block
    }
}

fn ssh_footer(
    endpoint: Option<&crate::ssh::endpoint::Endpoint>,
    shortcut: &str,
    width: u16,
) -> String {
    let Some(endpoint) = endpoint else {
        return super::modal::truncate(&format!(" SSH · {shortcut} Manage "), width);
    };
    let address = endpoint.address();
    let full = format!(
        " SSH · {}@{address} · {shortcut} Manage ",
        clean(&endpoint.user)
    );
    if Line::raw(full.as_str()).width() <= usize::from(width) {
        return full;
    }
    let short = format!(" SSH · {address} ");
    if Line::raw(short.as_str()).width() <= usize::from(width) {
        return short;
    }
    super::modal::truncate(&address, width)
}

fn render_summary(frame: &mut Frame, lines: Vec<Line<'static>>, inner: Rect) {
    let height = (lines.len() as u16).min(inner.height.saturating_sub(1));
    frame.render_widget(
        Paragraph::new(lines),
        Rect::new(
            inner.x,
            inner.bottom().saturating_sub(height + 1),
            inner.width,
            height,
        ),
    );
}

fn render_status(frame: &mut Frame, pane: &Pane, inner: Rect, theme: &Theme) {
    let status = pane
        .error
        .as_deref()
        .or_else(|| pane.warnings.first().map(String::as_str));
    let line = status.map_or_else(
        || super::policy::line(pane, inner.width, theme),
        |message| Line::styled(clean(message), theme.style(Role::Warning)),
    );
    frame.render_widget(
        Paragraph::new(line),
        Rect::new(
            inner.x,
            inner.bottom().saturating_sub(1),
            inner.width,
            inner.height.min(1),
        ),
    );
}

fn render_rows(
    frame: &mut Frame,
    pane: &Pane,
    area: Rect,
    theme: &Theme,
    active: bool,
    now: std::time::SystemTime,
) {
    let height = usize::from(area.height.saturating_sub(1));
    let start = pane.viewport_start(height);
    let (widths, headers) = columns(pane, area.width);
    let name_width = match widths.get(if area.width < 8 { 0 } else { 2 }) {
        Some(Constraint::Length(width)) => *width,
        _ => 0,
    };
    let rows = (start..pane.row_count()).take(height).map(|row| {
        if pane.has_parent() && row == 0 {
            return parent_row(pane, area.width, theme, active);
        }
        let i = pane.visible[row - usize::from(pane.has_parent())];
        let entry = &pane.entries[i];
        let cursor = pane.entry_focused(entry);
        let focus = if cursor && active {
            Some(Role::Cursor)
        } else if cursor {
            Some(Role::InactiveCursor)
        } else {
            None
        };
        let style = focus.map_or_else(Style::default, |role| theme.style(role));
        Row::new(cells(
            entry, pane, area.width, name_width, now, theme, focus, active,
        ))
        .style(style)
    });
    frame.render_widget(
        Table::new(rows, widths)
            .header(Row::new(headers).style(theme.style(Role::Header)))
            .column_spacing(1),
        area,
    );
    if pane.visible.is_empty() {
        render_empty(frame, pane, area);
    }
}

fn parent_row(pane: &Pane, width: u16, theme: &Theme, active: bool) -> Row<'static> {
    let cells = if width < 8 {
        vec![Cell::from("..")]
    } else {
        vec![Cell::from(""), Cell::from(""), Cell::from("..")]
    };
    let style = if pane.parent_focused() {
        theme.style(if active {
            Role::Cursor
        } else {
            Role::InactiveCursor
        })
    } else {
        theme.style(Role::Directory)
    };
    Row::new(cells).style(style)
}

fn render_empty(frame: &mut Frame, pane: &Pane, area: Rect) {
    let offset = 1 + u16::from(pane.has_parent());
    frame.render_widget(
        Paragraph::new(
            if pane.pending.is_some() || (pane.is_remote() && pane.listing) {
                "Loading directory…"
            } else if !pane.filter.is_empty() {
                "No matches — FILTER active"
            } else {
                "No visible entries"
            },
        ),
        Rect::new(
            area.x,
            area.y.saturating_add(offset),
            area.width,
            area.height.saturating_sub(offset),
        ),
    );
}

fn columns(pane: &Pane, width: u16) -> (Vec<Constraint>, Vec<Cell<'static>>) {
    let columns = pane.columns.visible(width, &pane.measurements);
    if width < 8 {
        return (vec![Constraint::Length(width)], vec![Cell::from("Name")]);
    }
    let mut widths = vec![Constraint::Length(3), Constraint::Length(2)];
    let mut headers = vec![Cell::from(""), Cell::from("T"), Cell::from("Name")];
    let mut details = Vec::new();
    if columns.size {
        details.extend([
            Constraint::Length(pane.measurements.number),
            Constraint::Length(1),
        ]);
        headers.push(Cell::from(
            ratatui::text::Line::from("Size").alignment(Alignment::Right),
        ));
        headers.push(Cell::from(""));
    }
    for (length, name, enabled) in [
        (16, modified_header(pane.fuzzy_timestamps), columns.modified),
        (
            pane.measurements.attributes,
            pane.permissions.column_heading(),
            columns.attributes,
        ),
        (pane.measurements.owner.min(24), "Owner", columns.owner),
    ] {
        if enabled {
            details.push(Constraint::Length(length));
            headers.push(Cell::from(name));
        }
    }
    let reserved: u16 = details
        .iter()
        .map(|c| match c {
            Constraint::Length(n) => *n,
            _ => 0,
        })
        .sum();
    let spacing = (headers.len() - 1) as u16;
    let available = width.saturating_sub(5 + reserved + spacing);
    widths.push(Constraint::Length(
        pane.measurements.name.clamp(16, 64).min(available),
    ));
    widths.extend(details);
    (widths, headers)
}

fn modified_header(fuzzy: bool) -> &'static str {
    if fuzzy { "Modified" } else { "Modified UTC" }
}

fn cells(
    entry: &Entry,
    pane: &Pane,
    width: u16,
    name_width: u16,
    now: std::time::SystemTime,
    theme: &Theme,
    focus: Option<Role>,
    active: bool,
) -> Vec<Cell<'static>> {
    let columns = pane.columns.visible(width, &pane.measurements);
    let decorate = |base: Style| focus.map_or(base, |role| base.patch(theme.style(role)));
    let mut cells = identity_cells(entry, pane, theme, width < 8, name_width, decorate, active);
    if width < 8 {
        return cells;
    }
    if columns.size {
        let (number, unit) = super::measure::parts(entry, pane.human_sizes);
        cells.push(
            Cell::from(ratatui::text::Line::from(number).alignment(Alignment::Right))
                .style(decorate(theme.size_style(entry.size))),
        );
        cells.push(Cell::from(unit).style(decorate(theme.size_style(entry.size))));
    }
    if columns.modified {
        cells.push(
            Cell::from(listing_timestamp(
                entry.modified,
                pane.fuzzy_timestamps,
                now,
            ))
            .style(decorate(theme.time_style(entry.modified, now))),
        );
    }
    if columns.attributes {
        cells.push(permission_cell(entry, pane.permissions, theme, decorate));
    }
    if columns.owner {
        cells.push(
            Cell::from(clean(&entry.owner_display(pane.owner_display)))
                .style(decorate(theme.style(Role::Label))),
        );
    }
    cells
}

fn identity_cells(
    entry: &Entry,
    pane: &Pane,
    theme: &Theme,
    compact: bool,
    name_width: u16,
    decorate: impl Fn(Style) -> Style,
    active: bool,
) -> Vec<Cell<'static>> {
    let type_style = decorate(theme.entry_style(entry));
    let name_style = decorate(
        if pane.ignore == IgnoreMode::Dim && entry.ignored == Some(true) {
            theme.ignored_name_style(entry, active)
        } else {
            theme.name_style(entry)
        },
    );
    let marked = pane.marked(entry);
    let marker = if marked { "[*]" } else { "   " };
    let name = super::measure::name(
        entry,
        name_width.saturating_sub(if compact && marked { 3 } else { 0 }),
    );
    if compact {
        let mut spans = vec![Span::styled(name, name_style)];
        if marked {
            spans.insert(0, Span::styled(marker, decorate(theme.style(Role::Marked))));
        }
        return vec![Cell::from(Line::from(spans))];
    }
    vec![
        Cell::from(marker).style(decorate(theme.style(if marked {
            Role::Marked
        } else {
            Role::Normal
        }))),
        Cell::from(Line::from(vec![
            Span::styled(indicator(entry), type_style),
            Span::styled(
                if entry.hidden { "h" } else { " " },
                decorate(theme.hidden_indicator_style(entry.hidden)),
            ),
        ])),
        Cell::from(Line::from(Span::styled(name, name_style))),
    ]
}

fn permission_cell(
    entry: &Entry,
    permissions: crate::permissions::PermissionDisplay,
    theme: &Theme,
    decorate: impl Fn(Style) -> Style,
) -> Cell<'static> {
    let spans = permission_spans(entry, permissions, theme)
        .into_iter()
        .map(|mut span| {
            span.style = decorate(span.style);
            span
        })
        .collect::<Vec<_>>();
    Cell::from(Line::from(spans))
}

pub(super) fn permission_spans(
    entry: &Entry,
    permissions: crate::permissions::PermissionDisplay,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let text = crate::permissions::attributes(entry, permissions);
    let windows_symbolic =
        crate::permissions::windows_symbolic_attributes(entry, permissions).is_some();
    let numeric_attributes = permissions == crate::permissions::PermissionDisplay::Octal
        && (entry.mode.is_some() || entry.windows_attributes.is_some());
    Line::raw(text)
        .styled_graphemes(Style::default())
        .enumerate()
        .map(|(index, value)| {
            let style = if windows_symbolic {
                theme.style(if value.symbol == "-" {
                    Role::Muted
                } else {
                    Role::Attribute
                })
            } else if numeric_attributes {
                theme.style(Role::Attribute)
            } else if index == 0 {
                theme.entry_style(entry)
            } else if entry.mode.is_some()
                && permissions == crate::permissions::PermissionDisplay::Symbolic
            {
                theme.permission_style(value.symbol.chars().next().unwrap_or('?'))
            } else {
                theme.style(Role::Warning)
            };
            Span::styled(value.symbol.to_owned(), style)
        })
        .collect()
}

pub(super) fn listing_timestamp(
    time: Option<std::time::SystemTime>,
    fuzzy: bool,
    now: std::time::SystemTime,
) -> String {
    if fuzzy {
        time.map_or_else(
            || "unavailable".into(),
            |time| crate::fuzzy_time::fuzzy_time(time, now),
        )
    } else {
        timestamp(time)
    }
}

pub(super) fn indicator(entry: &Entry) -> &'static str {
    type_indicator(entry.kind, entry.executable, entry.error.is_some())
}

pub(super) fn type_indicator(kind: EntryKind, executable: bool, broken: bool) -> &'static str {
    match kind {
        EntryKind::File => file_indicator(executable),
        EntryKind::Link => link_indicator(broken),
        EntryKind::Directory => "d",
        EntryKind::Junction => "j",
        EntryKind::ReparsePoint => "r",
        EntryKind::Socket => "s",
        EntryKind::Fifo => "p",
        EntryKind::Device => "D",
        EntryKind::Unknown => "?",
    }
}

fn file_indicator(executable: bool) -> &'static str {
    if executable { "*" } else { "-" }
}

fn link_indicator(broken: bool) -> &'static str {
    if broken { "!" } else { "@" }
}

pub(super) fn size(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "unavailable".into(),
        |bytes| {
            let (value, unit) = crate::size::show_size(bytes, Some(crate::size::SizeScale::Binary));
            format!("{value} {unit}")
        },
    )
}

pub(super) fn timestamp(time: Option<std::time::SystemTime>) -> String {
    let Some(time) = time else {
        return "unavailable".into();
    };
    let nanos = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    let Ok(date) = time::OffsetDateTime::from_unix_timestamp_nanos(nanos) else {
        return "outside supported date range".into();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09}",
        date.year(),
        date.month() as u8,
        date.day(),
        date.hour(),
        date.minute(),
        date.second(),
        date.nanosecond()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_indicators_keep_file_flags_separate_from_other_entry_kinds() {
        for executable in [false, true] {
            for broken in [false, true] {
                for (kind, expected) in [
                    (EntryKind::Directory, "d"),
                    (EntryKind::File, if executable { "*" } else { "-" }),
                    (EntryKind::Link, if broken { "!" } else { "@" }),
                    (EntryKind::Junction, "j"),
                    (EntryKind::ReparsePoint, "r"),
                    (EntryKind::Socket, "s"),
                    (EntryKind::Fifo, "p"),
                    (EntryKind::Device, "D"),
                    (EntryKind::Unknown, "?"),
                ] {
                    assert_eq!(type_indicator(kind, executable, broken), expected);
                }
            }
        }
    }

    #[test]
    fn timestamps_retain_precision_and_out_of_range_metadata_cannot_panic() {
        use std::time::{Duration, UNIX_EPOCH};
        // Windows SystemTime stores FILETIME ticks of 100 ns, before formatting.
        let fractional = if cfg!(windows) { "100" } else { "123" };
        assert_eq!(
            timestamp(Some(UNIX_EPOCH + Duration::new(1, 123))),
            format!("1970-01-01 00:00:01.000000{fractional}")
        );
        assert_eq!(
            timestamp(Some(UNIX_EPOCH + Duration::new(1, 123_456_700))),
            "1970-01-01 00:00:01.123456700"
        );
        assert_eq!(
            timestamp(Some(UNIX_EPOCH - Duration::from_secs(1))),
            "1969-12-31 23:59:59.000000000"
        );
        let extreme = UNIX_EPOCH
            .checked_add(Duration::from_secs(253_402_300_800))
            .unwrap();
        assert_eq!(timestamp(Some(extreme)), "outside supported date range");
    }
}

#[cfg(test)]
mod ssh_footer_tests {
    use super::*;
    use crate::ssh::endpoint::Endpoint;

    #[test]
    fn footer_preserves_the_host_and_port_before_shortcut_and_user() {
        let endpoint = Endpoint::parse("username@build:2222").unwrap();
        assert_eq!(
            ssh_footer(Some(&endpoint), "Ctrl+s", 60),
            " SSH · username@build:2222 · Ctrl+s Manage "
        );
        assert_eq!(
            ssh_footer(Some(&endpoint), "Ctrl+s", 18),
            " SSH · build:2222 "
        );
        assert_eq!(ssh_footer(Some(&endpoint), "Ctrl+s", 10), "build:2222");
        assert_eq!(Endpoint::parse("user@[::1]").unwrap().address(), "[::1]");
        assert_eq!(Endpoint::parse("user@host").unwrap().address(), "host");
    }
}
