use crate::app::App;
use ratatui::layout::Rect;

/// File panes, optional metadata and stable bottom controls.
#[derive(Clone, Debug)]
pub struct Geometry {
    pub compound_extension_review: Option<super::CheckLayout>,
    pub policy_controls: Vec<super::PolicyControl>,
    pub policy_menu: Option<super::PolicyLayout>,
    pub workflow: Option<super::workflow::Layout>,
    pub(crate) area: Rect,
    pub path_controls: Vec<super::PathControl>,
    pub(crate) ssh: Option<super::ssh::Layout>,
    pub path_picker: Option<super::PathLayout>,
    pub context_help: Option<super::ContextLayout>,
    pub context_control: Option<Rect>,
    pub modal_close: Option<Rect>,
    pub help: Option<super::help::HelpLayout>,
    pub pattern: Option<super::PatternLayout>,
    pub(super) operation_layout: Option<super::operations::Layout>,
    pub operation_controls: Vec<super::OperationControl>,
    pub operation_scroll_limit: usize,
    pub panes: [Option<Rect>; 2],
    pub listing_rows: [usize; 2],
    pub selection_counts: [crate::app::SelectionCounts; 2],
    pub divider: Option<Rect>,
    pub sidebar: Option<Rect>,
    pub status: Rect,
    pub status_controls: Vec<(Rect, crate::input::Action)>,
    pub(super) status_segments: Vec<super::status::Control>,
    pub toasts: Vec<super::Toast>,
    pub notification_history: Option<super::HistoryLayout>,
    pub footer: Rect,
    pub footer_controls: Vec<super::FooterControl>,
    pub menu: Option<Rect>,
    pub menu_layout: Option<super::modal::Layout<()>>,
    pub diagnostics: Option<Rect>,
    pub diagnostics_scroll_limit: u16,
    pub overlay_scroll_limit: u16,
    pub metadata_scroll_limit: u16,
    pub metadata_controls: Vec<super::MetadataControl>,
}

impl Geometry {
    /// Eligibility from the same measured controls used for rendering and mouse input.
    pub fn operation_enabled(&self, key: crossterm::event::KeyCode) -> bool {
        self.operation_layout.as_ref().is_some_and(|layout| {
            layout
                .shell
                .actions
                .iter()
                .any(|region| region.action.enabled && region.action.key == key)
        })
    }

    pub(crate) fn operation_page_height(&self) -> isize {
        self.operation_layout
            .as_ref()
            .map_or(0, |layout| layout.body.height as isize)
    }

    pub(crate) fn operation_scroll_contains(&self, column: u16, row: u16) -> bool {
        self.operation_layout
            .as_ref()
            .is_some_and(|layout| layout.body.contains((column, row).into()))
    }

    /// Modal actions use the shared shell's enabled hit test; field/job targets use
    /// the visible rows measured in that same layout.
    pub fn operation_target(&self, column: u16, row: u16) -> Option<super::OperationTarget> {
        self.operation_layout
            .as_ref()
            .and_then(|layout| layout.shell.hit(column, row).copied())
            .or_else(|| {
                self.operation_controls
                    .iter()
                    .find(|control| {
                        !matches!(control.target, super::OperationTarget::Key(_))
                            && control.area.contains((column, row).into())
                    })
                    .map(|control| control.target)
            })
    }
}

/// Width-driven layout never depends on a directory's longest filename.
pub fn geometry(app: &App, area: Rect) -> Geometry {
    let status_rows = super::status::rows(app, area);
    let height = area.height.saturating_sub(1 + status_rows);
    let body = Rect::new(area.x, area.y, area.width, height);
    let mut geometry = initial_geometry(app, area, height);
    geometry.workflow = app
        .footer_workflow
        .as_ref()
        .map(|flow| super::workflow::layout(flow, geometry.footer));
    if geometry.workflow.is_none() {
        geometry.footer_controls = super::footer::controls(app, geometry.footer);
    }
    if app.visible_panes(area.width).len() == 2 {
        let width = ((u32::from(body.width) * u32::from(app.split_percent.clamp(20, 80)) / 100)
            as u16)
            .clamp(24, body.width.saturating_sub(24));
        geometry.divider = Some(Rect::new(body.x + width - 1, body.y, 2, height));
        geometry.panes = [
            Some(Rect::new(body.x, body.y, width, height)),
            Some(Rect::new(
                body.x + width,
                body.y,
                body.width - width,
                height,
            )),
        ];
    } else if app.sidebar_visible(body.width) {
        sidebar(&mut geometry, app, body);
    } else {
        geometry.panes[app.active] = Some(body);
    }
    geometry.context_control = geometry
        .menu_layout
        .as_ref()
        .and_then(|shell| shell.help)
        .or_else(|| {
            context_control(
                app,
                geometry.operation_layout.as_ref(),
                geometry.pattern.as_ref(),
                geometry.path_picker.as_ref(),
            )
        });
    geometry.policy_controls = super::policy::controls(app, &geometry.panes);
    geometry.policy_menu =
        super::policy_menu::layout(app, area, &geometry.policy_controls, &geometry.panes);
    geometry.path_controls = super::path_navigation::headers(app, &geometry.panes);
    finish_geometry(app, area, &mut geometry);
    geometry
}

fn finish_geometry(app: &App, area: Rect, geometry: &mut Geometry) {
    let bounds = super::overlay_bounds(app, area);
    geometry.context_control = geometry
        .policy_menu
        .as_ref()
        .and_then(|layout| layout.shell.help)
        .or(geometry.context_control);
    scroll_limits(app, geometry, bounds);
    geometry.ssh = app
        .ssh_dialog
        .as_ref()
        .map(|dialog| super::ssh::layout(dialog, bounds));
    geometry.context_control = geometry
        .ssh
        .as_ref()
        .and_then(super::ssh::Layout::help)
        .or(geometry.context_control);
    geometry.notification_history = super::notifications::history(app, bounds);
    geometry.status_segments = super::status::controls(app, geometry.status);
    geometry.status_controls = geometry
        .status_segments
        .iter()
        .filter_map(|(area, _, _, action)| action.map(|action| (*area, action)))
        .collect();
    geometry.toasts = super::notifications::toasts(app, area);
    geometry.modal_close = geometry
        .context_help
        .as_ref()
        .and_then(|help| help.shell.close)
        .or_else(|| geometry.path_picker.as_ref().and_then(|p| p.shell.close))
        .or_else(|| {
            geometry
                .notification_history
                .as_ref()
                .and_then(|h| h.shell.close)
                .or_else(|| close_control(app, geometry))
        });
}

fn initial_geometry(app: &App, area: Rect, height: u16) -> Geometry {
    let bounds = super::overlay_bounds(app, area);
    let (operation_controls, operation_scroll_limit, operation_layout) =
        super::operations::geometry(app, bounds);
    let pattern = super::pattern::layout(app, bounds);
    let menu_layout = menu_layout(app, bounds);
    Geometry {
        compound_extension_review: super::compound_check::layout(app, bounds),
        policy_controls: Vec::new(),
        policy_menu: None,
        workflow: None,
        area,
        path_controls: Vec::new(),
        ssh: None,
        path_picker: super::path_picker::layout(app, bounds),
        notification_history: None,
        status_controls: Vec::new(),
        status_segments: Vec::new(),
        toasts: Vec::new(),
        context_help: super::help::context::layout(app, bounds),
        context_control: None,
        modal_close: None,
        help: super::help::layout(app, bounds),
        pattern,
        operation_layout,
        operation_controls,
        operation_scroll_limit,
        panes: [None, None],
        listing_rows: [0, 0],
        selection_counts: [Default::default(); 2],
        overlay_scroll_limit: 0,
        metadata_scroll_limit: 0,
        metadata_controls: Vec::new(),
        divider: None,
        sidebar: None,
        footer_controls: Vec::new(),
        menu: menu_layout.as_ref().map(|shell| shell.outer),
        menu_layout,
        diagnostics: app.diagnostics.then(|| super::diagnostics::area(bounds)),
        diagnostics_scroll_limit: 0,
        status: Rect::new(
            area.x,
            area.y + height,
            area.width,
            super::status::rows(app, area),
        ),
        footer: footer_area(area),
    }
}

fn footer_area(area: Rect) -> Rect {
    Rect::new(
        area.x,
        area.bottom().saturating_sub(1),
        area.width,
        u16::from(area.height >= 1),
    )
}

fn menu_layout(app: &App, area: Rect) -> Option<super::modal::Layout<()>> {
    if app.view_menu.is_some() {
        Some(super::view::layout(app, area))
    } else if app.profile_menu.is_some() {
        Some(super::profiles::layout(app, area))
    } else {
        None
    }
}

fn sidebar(geometry: &mut Geometry, app: &App, body: Rect) {
    let width = (body.width / 3).min(48);
    let info_x = if app.sidebar_left {
        body.x
    } else {
        body.right() - width
    };
    let pane_x = if app.sidebar_left {
        body.x + width
    } else {
        body.x
    };
    geometry.sidebar = Some(Rect::new(info_x, body.y, width, body.height));
    geometry.panes[app.active] = Some(Rect::new(pane_x, body.y, body.width - width, body.height));
}

fn scroll_limits(app: &App, geometry: &mut Geometry, area: Rect) {
    for (id, area) in geometry.panes.iter().enumerate() {
        if let Some(area) = area {
            let counts = app.panes[id].selection_counts();
            geometry.selection_counts[id] = counts;
            geometry.listing_rows[id] =
                super::summary::row_count(app.panes[id].visible.len(), counts, *area);
        }
    }
    geometry.overlay_scroll_limit = geometry
        .help
        .as_ref()
        .map_or(0, |layout| layout.scroll_limit);
    metadata_geometry(app, geometry, area);
}

fn metadata_geometry(app: &App, geometry: &mut Geometry, area: Rect) {
    let sidebar = geometry
        .sidebar
        .map(|area| super::metadata::geometry(app, area, false));
    geometry.metadata_scroll_limit = sidebar.as_ref().map_or(0, |layout| layout.limit);
    let visible = if app.popup {
        let popup = super::metadata::geometry(app, area, true);
        if !app.help {
            geometry.overlay_scroll_limit = popup.limit;
        }
        if crate::input::HelpTopic::current(app).is_some() {
            geometry.context_control = popup.help;
        }
        geometry.modal_close = popup.close;
        Some(popup)
    } else {
        sidebar
    };
    if !app.help && geometry.menu.is_none() {
        geometry.metadata_controls = visible.map_or_else(Vec::new, |layout| layout.controls);
    }
}

fn context_control(
    app: &App,
    operation: Option<&super::operations::Layout>,
    pattern: Option<&super::PatternLayout>,
    path: Option<&super::PathLayout>,
) -> Option<Rect> {
    crate::input::HelpTopic::current(app)?;
    if app.popup {
        return None;
    }
    if let Some(layout) = operation {
        return layout.shell.help;
    }
    pattern
        .and_then(|layout| layout.shell.help)
        .or_else(|| path.and_then(|layout| layout.shell.help))
}

fn close_control(app: &App, geometry: &Geometry) -> Option<Rect> {
    if let Some(layout) = &geometry.context_help {
        return layout.shell.close;
    }
    if let Some(layout) = &geometry.operation_layout {
        return layout.shell.close;
    }
    if let Some(layout) = &geometry.pattern {
        return layout.shell.close;
    }
    if let Some(shell) = &geometry.menu_layout {
        return shell.close;
    }
    if app.diagnostics {
        return None;
    }
    if let Some(layout) = &geometry.help {
        return layout
            .picker
            .as_ref()
            .map_or(layout.close, |picker| picker.shell.close);
    }
    geometry.modal_close
}
