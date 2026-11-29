//! Measured path controls shared by drawing and input.
use crate::{
    app::{App, NavigationTarget},
    color::{Role, Theme},
};
use ratatui::{Frame, layout::Rect, widgets::Paragraph};

/// One rendered path slice; None targets the full-path picker.
#[derive(Clone, Debug)]
pub struct PathControl {
    pub area: Rect,
    pub pane: usize,
    pub source: NavigationTarget,
    pub(crate) context: u64,
    pub target: Option<NavigationTarget>,
    pub text: String,
}

pub(super) fn headers(app: &App, panes: &[Option<Rect>; 2]) -> Vec<PathControl> {
    panes
        .iter()
        .enumerate()
        .flat_map(|(pane, area)| area.map(|area| header(app, pane, area)).unwrap_or_default())
        .collect()
}

fn header(app: &App, id: usize, area: Rect) -> Vec<PathControl> {
    let pane = &app.panes[id];
    let inner_width = area.width.saturating_sub(2);
    let (marker, width, _) = super::path_title::header_parts(pane, id == app.active, inner_width);
    if area.height == 0 || width == 0 {
        return Vec::new();
    }
    let mut x = area.x + 1 + marker.len() as u16;
    let source = NavigationTarget::directory(pane);
    pieces(&source, width)
        .into_iter()
        .filter_map(|(text, target)| {
            let width = super::modal::width(&text);
            let text = if target.is_none() && text.starts_with('…') {
                "…".to_owned()
            } else {
                text
            };
            let hit_width = super::modal::width(&text);
            let control = PathControl {
                area: Rect::new(x, area.y, hit_width, 1),
                pane: id,
                source: source.clone(),
                context: pane.context,
                target,
                text,
            };
            x += width;
            (hit_width > 0).then_some(control)
        })
        .collect()
}

fn pieces(path: &NavigationTarget, width: u16) -> Vec<(String, Option<NavigationTarget>)> {
    let (shown, leading, ending) = super::path_title::measured(path, width);
    let full = super::clean(&super::path_title::display(path));
    let segments = path.segments();
    let mut result = slices(&segments, 0, leading);
    if shown != full {
        let suffix_len = full.len() - ending;
        let middle = &shown[leading..shown.len() - suffix_len];
        result.push((middle.to_owned(), None));
        result.extend(slices(&segments, ending, full.len()));
    }
    result
}

fn slices(
    segments: &[crate::navigation::PathSegment<NavigationTarget>],
    start: usize,
    end: usize,
) -> Vec<(String, Option<NavigationTarget>)> {
    let mut offset = 0;
    let mut result = Vec::new();
    for segment in segments {
        let right = offset + segment.text.len();
        let left = start.max(offset);
        let until = end.min(right);
        if left < until {
            result.push((
                segment.text[left - offset..until - offset].to_owned(),
                Some(segment.path.clone()),
            ));
        }
        offset = right;
    }
    result
}

pub(super) fn render(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    controls: &[PathControl],
    pane: usize,
) {
    for control in controls.iter().filter(|c| c.pane == pane) {
        let hovered = app
            .path_pointer
            .is_some_and(|(x, y)| control.area.contains((x, y).into()));
        let style = if hovered {
            theme.style(Role::PathHover)
        } else if theme.level == colored_text::ColorLevel::NoColor {
            theme
                .style(Role::Normal)
                .remove_modifier(ratatui::style::Modifier::BOLD)
        } else {
            ratatui::style::Style {
                fg: theme.style(Role::Header).fg,
                ..theme.style(Role::Normal)
            }
        };
        frame.render_widget(
            Paragraph::new(control.text.clone()).style(style),
            control.area,
        );
    }
}
