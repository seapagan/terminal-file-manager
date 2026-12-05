//! Shared label/value presentation for the metadata sidebar and floating popup.
#[cfg(test)]
mod cached_tests;
use super::{
    clean,
    listing::{listing_timestamp, permission_spans, size},
    text::wrap_line,
};
use crate::{
    app::{App, Detail, MetadataFormat},
    color::{Role, Theme},
    input::Action,
};
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};

struct Field {
    label: &'static str,
    value: Line<'static>,
    action: Option<Action>,
}

impl Field {
    fn plain(label: &'static str, value: String, theme: &Theme) -> Self {
        let role = match label {
            "Error" | "Owner error" => Role::Error,
            "Keys" => Role::Key,
            _ => Role::Value,
        };
        Self {
            label,
            value: Line::styled(clean(&value), theme.style(role)),
            action: None,
        }
    }
    fn interactive(mut self, detail: &Detail, format: &MetadataFormat, theme: &Theme) -> Self {
        if self.label == "Attributes"
            && let Some(entry) = &detail.entry
        {
            self.value = Line::from(permission_spans(entry, format.permissions, theme));
            self.action = (entry.mode.is_some() || entry.windows_attributes.is_some())
                .then_some(Action::Permissions);
        } else if self.label == crate::owner::METADATA_LABEL {
            self.action = Some(Action::OwnerDisplay);
        } else if time_label(self.label) {
            self.action = Some(Action::FuzzyTimestamps);
        }
        self
    }
}

/// A visible value run; labels, borders and padding are never actionable.
#[derive(Clone, Debug)]
pub struct MetadataControl {
    pub area: Rect,
    pub action: Action,
}

type Row = (Line<'static>, Option<Action>, u16);

struct Layout {
    area: Rect,
    inner: Rect,
    shell: Option<super::modal::Layout<Action>>,
    lines: Vec<Line<'static>>,
    controls: Vec<MetadataControl>,
    scroll: u16,
    limit: u16,
}

pub(super) fn render(frame: &mut Frame, app: &App, bounds: Rect, theme: &Theme, floating: bool) {
    let layout = layout(app, bounds, theme, floating);
    if let Some(shell) = &layout.shell {
        super::modal::render_measured(frame, shell, "Metadata — ↑/↓ or wheel", theme, Role::Header);
        frame.render_widget(
            Paragraph::new(layout.lines).scroll((layout.scroll, 0)),
            layout.inner,
        );
        super::modal::actions::render(frame, shell, theme, None);
    } else {
        frame.render_widget(Clear, layout.area);
        frame.render_widget(
            Paragraph::new(layout.lines)
                .scroll((layout.scroll, 0))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Metadata — wheel scrolls")
                        .border_style(theme.style(Role::Header)),
                ),
            layout.area,
        );
    }
}

fn fields(app: &App, theme: &Theme, floating: bool) -> Vec<Field> {
    let detail = &app.details[app.active];
    let pane = app.metadata_format(floating);
    let now = app.now;
    if let Some(error) = &detail.stale {
        return stale_fields(app, error, theme, floating);
    }
    let mut fields = entry_fields(detail, &pane, now);
    if let Some(endpoint) = app.panes[app.active].ssh_endpoint() {
        fields.push(("SSH host", endpoint.to_string()));
    }
    if let Some(totals) = &detail.totals {
        match totals {
            Ok(totals) => {
                fields.push((
                    "Descendants",
                    format!(
                        "{} files, {} directories, {}{}",
                        totals.files,
                        totals.directories,
                        size(Some(totals.bytes)),
                        if totals.errors.is_empty() {
                            ""
                        } else {
                            " — INCOMPLETE"
                        }
                    ),
                ));
                fields.extend(totals.errors.iter().map(|error| ("Error", error.clone())));
            }
            Err(error) => fields.push(("Error", error.clone())),
        }
    }
    if detail.counting {
        fields.push((
            "Status",
            format!(
                "Calculating totals… {} cancels",
                app.shortcut(Action::Cancel, "Esc")
            ),
        ));
    }
    fields.push(("Keys", keys_help(app, floating)));
    fields
        .into_iter()
        .map(|(label, value)| Field::plain(label, value, theme).interactive(detail, &pane, theme))
        .collect()
}

fn stale_fields(app: &App, error: &str, theme: &Theme, floating: bool) -> Vec<Field> {
    vec![
        Field::plain("Status", "Stale directory listing".into(), theme),
        Field::plain("Error", error.into(), theme),
        Field::plain(
            "Keys",
            if floating {
                format!("{} closes", app.shortcut(Action::Cancel, "Esc"))
            } else {
                format!(
                    "{}: refresh; reopen to select a new context",
                    app.shortcut(Action::Refresh, "r")
                )
            },
            theme,
        ),
    ]
}

fn time_label(label: &str) -> bool {
    matches!(label, "Modified" | "Created" | "Accessed")
}

fn time_field(
    label: &'static str,
    time: Option<std::time::SystemTime>,
    pane: &MetadataFormat,
    now: std::time::SystemTime,
) -> (&'static str, String) {
    let mut value = listing_timestamp(time, pane.fuzzy_timestamps, now);
    if !pane.fuzzy_timestamps && time.is_some() {
        value.push_str(" (UTC)");
    }
    (label, value)
}

fn entry_fields(
    detail: &Detail,
    pane: &MetadataFormat,
    now: std::time::SystemTime,
) -> Vec<(&'static str, String)> {
    let Some(entry) = &detail.entry else {
        return vec![("Status", "No visible entry".into())];
    };
    let mut fields = vec![
        ("Name", entry.name.to_string_lossy().into_owned()),
        ("Path", display_path(entry)),
        ("Canonical", canonical_path(detail)),
        ("Type", format!("{:?}", entry.kind)),
        ("Size", size(entry.size)),
        time_field("Modified", entry.modified, pane, now),
        time_field("Created", entry.created, pane, now),
        time_field("Accessed", entry.accessed, pane, now),
        (
            "Attributes",
            crate::permissions::attributes(entry, pane.permissions),
        ),
        (
            crate::owner::METADATA_LABEL,
            entry.owner_display(pane.owner_display),
        ),
    ];
    #[cfg(windows)]
    if let Some(error) = entry.windows_owner.error()
        && entry.error.as_deref() != Some(error)
    {
        fields.push(("Owner error", error.into()));
    }
    fields.extend(link_field(entry, detail));
    if let Some(error) = &entry.error {
        fields.push(("Error", error.clone()));
    }
    fields
}

fn display_path(entry: &crate::fs::Entry) -> String {
    entry.remote_path().map_or_else(
        || entry.local_path().display().to_string(),
        |path| String::from_utf8_lossy(path).into_owned(),
    )
}

fn canonical_path(detail: &Detail) -> String {
    if let Some(path) = &detail.remote_canonical {
        return String::from_utf8_lossy(path.as_bytes()).into_owned();
    }
    detail.canonical.as_ref().map_or_else(
        || {
            if detail.canonical_pending {
                "Resolving…"
            } else {
                "Unavailable"
            }
            .into()
        },
        |path| path.display().to_string(),
    )
}

fn link_field(entry: &crate::fs::Entry, detail: &Detail) -> Option<(&'static str, String)> {
    if let Some(path) = &detail.remote_link_target {
        return Some((
            "Link target",
            String::from_utf8_lossy(path.as_bytes()).into_owned(),
        ));
    }
    (matches!(
        entry.kind,
        crate::fs::EntryKind::Link
            | crate::fs::EntryKind::Junction
            | crate::fs::EntryKind::ReparsePoint
    ) || entry.link_target.is_some())
    .then(|| {
        (
            "Link target",
            entry
                .link_target
                .as_ref()
                .map_or_else(|| "unavailable".into(), |p| p.display().to_string()),
        )
    })
}

fn rows(fields: &[Field], width: u16, theme: &Theme) -> Vec<Row> {
    let label_width = label_width(fields, width);
    let value_width = usize::from(width).saturating_sub(label_width);
    fields
        .iter()
        .flat_map(|field| {
            wrap_line(field.value.clone(), value_width)
                .into_iter()
                .enumerate()
                .map(move |(index, value)| {
                    let label = if index == 0 {
                        format!("{}:", field.label)
                    } else {
                        String::new()
                    };
                    let label: String = label.chars().take(label_width.saturating_sub(1)).collect();
                    let length = value.width() as u16;
                    let mut spans = vec![Span::styled(
                        format!("{label:label_width$}"),
                        theme.style(Role::Label),
                    )];
                    spans.extend(value.spans);
                    (Line::from(spans), field.action, length)
                })
        })
        .collect()
}

fn label_width(fields: &[Field], width: u16) -> usize {
    fields
        .iter()
        .map(|field| field.label.len() + 2)
        .max()
        .unwrap_or(0)
        .min(usize::from(width / 2))
}

fn layout(app: &App, bounds: Rect, theme: &Theme, floating: bool) -> Layout {
    let fields = fields(app, theme, floating);
    let (shell, measured_rows) = if floating {
        let (shell, rows) = popup_layout(app, &fields, bounds, theme, &app.details[app.active]);
        (Some(shell), rows)
    } else {
        (None, Vec::new())
    };
    let (area, inner, rows) = if let Some(shell) = &shell {
        (shell.outer, shell.body, measured_rows)
    } else {
        (
            bounds,
            Block::default().borders(Borders::ALL).inner(bounds),
            rows(&fields, bounds.width.saturating_sub(2), theme),
        )
    };
    let limit =
        u16::try_from(rows.len().saturating_sub(usize::from(inner.height))).unwrap_or(u16::MAX);
    let scroll = if floating {
        app.overlay_scroll
    } else {
        app.metadata_scroll
    }
    .min(limit);
    let offset = label_width(&fields, inner.width) as u16;
    let mut controls = value_controls(&rows, inner, scroll, offset);
    if let Some(shell) = &shell {
        controls.extend(shell.actions.iter().map(|region| MetadataControl {
            area: region.area,
            action: region.action.intent,
        }));
    }
    Layout {
        area,
        inner,
        shell,
        lines: rows.into_iter().map(|(line, _, _)| line).collect(),
        controls,
        scroll,
        limit,
    }
}

fn popup_layout(
    app: &App,
    fields: &[Field],
    bounds: Rect,
    theme: &Theme,
    detail: &Detail,
) -> (super::modal::Layout<Action>, Vec<Row>) {
    let mut measured_rows = Vec::new();
    let shell = {
        let actions = [super::modal::actions::Action::custom(
            format!("{} Close", app.shortcut(Action::Cancel, "Esc")),
            Action::Cancel,
            crossterm::event::KeyCode::Esc,
        )];
        super::modal::Spec {
            title: "Metadata — ↑/↓ or wheel",
            help: true,
            content_width: label_width(fields, u16::MAX)
                + fields
                    .iter()
                    .map(|field| field.value.width())
                    .max()
                    .unwrap_or(0),
            pinned_rows: 0,
            footer_rows: 0,
            actions: &actions,
        }
        .measure(bounds, |width| {
            measured_rows = rows(fields, width, theme);
            if let Some(entry) = detail.entry.as_ref().filter(|_| detail.stale.is_none()) {
                let row = filename_row(entry);
                let row = row.wrap(width).remove(0).line(width, theme);
                measured_rows.insert(0, (row, None, 0));
            }
            measured_rows.len()
        })
    };
    (shell, measured_rows)
}

fn filename_row(entry: &crate::fs::Entry) -> super::modal::Row<()> {
    super::modal::Row::<()>::file(
        format!(
            "{}{}",
            entry.name.to_string_lossy(),
            if entry.kind == crate::fs::EntryKind::Directory
                || (entry.kind == crate::fs::EntryKind::Junction && entry.enterable)
            {
                "/"
            } else {
                ""
            }
        ),
        if entry.kind == crate::fs::EntryKind::File {
            super::modal::file_size(entry.size)
        } else {
            "—".into()
        },
    )
}

fn value_controls(rows: &[Row], inner: Rect, scroll: u16, offset: u16) -> Vec<MetadataControl> {
    rows.iter()
        .skip(usize::from(scroll))
        .take(usize::from(inner.height))
        .enumerate()
        .filter_map(|(row, (_, action, length))| {
            let action = (*action)?;
            let width = (*length).min(inner.width.saturating_sub(offset));
            (width > 0).then_some(MetadataControl {
                area: Rect::new(inner.x + offset, inner.y + row as u16, width, 1),
                action,
            })
        })
        .collect()
}

/// One measurement supplies all metadata input regions and scroll bounds.
pub(super) struct MetadataGeometry {
    pub limit: u16,
    pub controls: Vec<MetadataControl>,
    pub help: Option<Rect>,
    pub close: Option<Rect>,
}

pub(super) fn geometry(app: &App, bounds: Rect, floating: bool) -> MetadataGeometry {
    let layout = layout(
        app,
        bounds,
        &Theme::new(colored_text::ColorLevel::NoColor),
        floating,
    );
    MetadataGeometry {
        limit: layout.limit,
        controls: layout.controls,
        help: layout.shell.as_ref().and_then(|shell| shell.help),
        close: layout.shell.as_ref().and_then(|shell| shell.close),
    }
}

#[cfg(test)]
mod tests;

fn keys_help(app: &App, floating: bool) -> String {
    if app.panes[app.active].is_remote() {
        return if floating {
            format!("{} closes", app.shortcut(Action::Cancel, "Esc"))
        } else {
            "Wheel scrolls".into()
        };
    }
    format!(
        "{}: count/size on demand; {} {}",
        app.shortcut(Action::Count, "c"),
        app.shortcut(Action::Cancel, "Esc"),
        if floating {
            "cancels/closes"
        } else {
            "cancels the count"
        }
    )
}
