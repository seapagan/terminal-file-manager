use super::{Action, Bindings};
use crate::{
    app::{App, IgnoreMode, Request},
    listing::Grouping,
    settings::Settings,
    ui::Geometry,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use std::time::Duration;

/// Pure input controller; emitted requests are the only route to background I/O.
pub struct Controller {
    pub path_base_request: Option<crate::path_copy::BaseRequest>,
    pub path_copy_request: Option<crate::path_copy::CopyRequest>,
    pub(crate) ssh_profile_change: Option<crate::ssh::persistence::Command>,
    pub(crate) ssh_history_update: Option<crate::ssh::history::Recent>,
    pub(crate) ssh_session_action: Option<crate::ssh::dialog::SessionAction>,
    pub(crate) ssh_request: Option<crate::ssh::dialog::Connect>,
    pub app: App,
    pub quit: bool,
    pub save_session: bool,
    pub preferences_changed: bool,
    pub preferences: Settings,
    pub(super) pattern_preferences: (crate::app::PatternMode, bool),
    pub(super) bindings: Bindings,
    pub(super) filter_before: Option<(usize, String)>,
    pub(super) last_click: Option<(usize, crate::app::NavigationTarget, Duration)>,
    pub(super) ssh_input: super::ssh::StageInput,
    pub(super) dragging_divider: bool,
}

impl Controller {
    /// Own the authoritative app and validated keymap.
    pub fn new(mut app: App, bindings: Bindings, preferences: Settings) -> Self {
        preferences.apply_notifications(&mut app);
        app.keep_filter_on_navigation = preferences.keep_filter_on_navigation;
        app.help_rows = bindings.help_entries();
        app.metadata_presentation = preferences.metadata_presentation;
        app.profile_names = preferences.profiles.keys().cloned().collect();
        Self {
            pattern_preferences: (preferences.pattern_mode, preferences.pattern_case_sensitive),
            ssh_profile_change: None,
            ssh_history_update: None,
            ssh_session_action: None,
            ssh_request: None,
            path_copy_request: None,
            path_base_request: None,
            app,
            quit: false,
            save_session: false,
            preferences_changed: false,
            preferences,
            bindings,
            filter_before: None,
            last_click: None,
            ssh_input: Default::default(),
            dragging_divider: false,
        }
    }

    pub(super) fn handle_event(
        &mut self,
        event: Event,
        geometry: &Geometry,
        now: Duration,
    ) -> Vec<Request> {
        if super::policy_menu::handle(self, &event, geometry) {
            return Vec::new();
        }
        if super::pattern::handle(self, &event, geometry) {
            return Vec::new();
        }
        if super::diagnostics::handle(self, &event, geometry) {
            return Vec::new();
        }
        if super::operations::handle(self, &event, geometry) {
            return Vec::new();
        }
        self.event(event, geometry, now)
    }

    fn event(&mut self, event: Event, geometry: &Geometry, now: Duration) -> Vec<Request> {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.editing_key(key, geometry),
            Event::Paste(text) if self.filter_before.is_some() => {
                self.append_filter(&text);
                Vec::new()
            }
            Event::Paste(text) if self.app.profile_name.is_some() => {
                super::profiles::paste(self, &text);
                Vec::new()
            }
            Event::Mouse(event) => self.mouse(event, geometry, now),
            Event::Resize(width, height) => {
                super::scroll::resize(self, width, height);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn editing_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        geometry: &Geometry,
    ) -> Vec<Request> {
        if self.filter_before.is_some() {
            self.filter_key(key);
        } else if self.app.profile_menu.is_some() {
            super::profiles::key(self, key);
        } else if self.app.view_menu.is_some() {
            super::view::key(self, key, geometry);
        } else {
            return self.bound_key(key, geometry);
        }
        Vec::new()
    }

    fn bound_key(&mut self, key: crossterm::event::KeyEvent, geometry: &Geometry) -> Vec<Request> {
        self.bindings
            .action(key)
            .filter(|action| key.kind == KeyEventKind::Press || action.repeatable())
            .filter(|action| {
                !self.app.popup || super::metadata::accepts(self.preferred_action(*action))
            })
            .map_or_else(Vec::new, |action| self.dispatch(action, geometry))
    }

    pub(super) fn dispatch_action(&mut self, action: Action, geometry: &Geometry) -> Vec<Request> {
        if self.app.path_picker.is_some() {
            if action == Action::Cancel {
                self.app.path_picker = None;
            }
            return Vec::new();
        }
        self.app.path_pointer = None;
        let action = self.preferred_action(action);
        if self.app.help && !super::help::accepts(action) {
            return Vec::new();
        }
        if let Some(reason) = unavailable(&self.app, action) {
            self.app.status = reason.into();
            return Vec::new();
        }
        if super::operations::action(self, action, geometry) {
            return Vec::new();
        }
        if super::policy_menu::action(self, action)
            || super::path_copy::action(self, action)
            || self.application_action(action, geometry)
        {
            return Vec::new();
        }
        self.pane_action(action, geometry)
    }

    fn application_action(&mut self, action: Action, geometry: &Geometry) -> bool {
        use Action::*;
        match action {
            Diagnostics | DiagnosticsUp | DiagnosticsDown => {
                super::diagnostics::action(self, action, geometry)
            }
            SplitLeft => super::divider::adjust(self, self.app.split_percent.saturating_sub(5)),
            SplitRight => super::divider::adjust(self, self.app.split_percent.saturating_add(5)),
            ViewProfiles => super::profiles::open(self),
            Quit | SaveQuit => self.exit(action),
            ViewOptions => {
                self.app.view_menu = if self.app.view_menu.is_some() {
                    None
                } else {
                    Some(0)
                };
                self.app.popup = false;
                self.app.close_help();
            }
            KeepFilter | HumanSizes | FuzzyTimestamps | Permissions | ColumnSize
            | ColumnModified | ColumnAttributes | ColumnOwner | OwnerDisplay
            | MetadataPresentation => super::view::formatting(self, action),
            TogglePanes | Maximise | FocusPane | ToggleSidebar | Metadata | Help | FullPath => {
                self.layout(action, geometry)
            }
            _ => return super::ssh::action(self, action),
        }
        true
    }

    fn pane_action(&mut self, action: Action, geometry: &Geometry) -> Vec<Request> {
        use Action::*;
        match action {
            Up | Down | Home | End | PageUp | PageDown => self.movement(action, geometry),
            ExtendUp | ExtendDown => self.extend_selection(action, geometry),
            Enter | Parent | Back | Forward | Refresh => return self.navigate(action),
            Mark | MarkNext | SelectAll | ClearVisible | MarkExtension | MarkFinalExtension => {
                self.selection(action, geometry)
            }
            Hidden | Ignore | Sort | Reverse | Group => self.policy(action),
            Filter => self.begin_filter(),
            PatternSelection => super::pattern::open(self),
            Count => return self.count(geometry),
            Cancel => self.cancel(),
            // These actions are handled or normalized before pane dispatch.
            Diagnostics | DiagnosticsUp | DiagnosticsDown | SplitLeft | SplitRight
            | ViewProfiles | Quit | SaveQuit | ViewOptions | KeepFilter | HumanSizes
            | FuzzyTimestamps | Permissions | ColumnSize | ColumnModified | ColumnAttributes
            | ColumnOwner | OwnerDisplay | MetadataPresentation | TogglePanes | Maximise
            | FocusPane | ToggleSidebar | Metadata | Help | Info | Viewer | Editor | Path
            | FullPath | Zoxide | OppositeZoxide | ExitDirectory | Copy | Move | Mkdir
            | CreateFile | Trash | Delete | Rename | Attributes | Jobs | Notifications
            | DismissToast | DismissToasts | CopyQuick | MoveQuick | PathCopy | SortMenu
            | GroupMenu | HiddenMenu | IgnoreMenu | ConnectSsh => {}
        }
        Vec::new()
    }

    fn begin_filter(&mut self) {
        self.app.panes[self.app.active].filter_editor = Some(Default::default());
        self.filter_before = Some((
            self.app.active,
            self.app.panes[self.app.active].filter.clone(),
        ));
        self.app.status = "Filter: type to narrow; Enter accepts, Esc restores".into();
    }

    fn exit(&mut self, action: Action) {
        super::operations::exit(self, action == Action::SaveQuit);
    }

    fn extend_selection(&mut self, action: Action, geometry: &Geometry) {
        if !self.app.popup {
            let height = page_height(geometry, self.app.active);
            self.app.panes[self.app.active]
                .extend_range(if action == Action::ExtendUp { -1 } else { 1 }, height);
        }
    }

    fn selection(&mut self, action: Action, geometry: &Geometry) {
        let height = page_height(geometry, self.app.active);
        let pane = &mut self.app.panes[self.app.active];
        match action {
            Action::Mark => pane.toggle_mark(),
            Action::MarkNext => {
                pane.toggle_mark();
                pane.move_cursor(1, height);
            }
            Action::SelectAll => pane.select_all(),
            Action::MarkExtension | Action::MarkFinalExtension => pane.mark_extension(
                &self.preferences.effective_compound_extensions(),
                action == Action::MarkFinalExtension,
            ),
            Action::ClearVisible => pane.clear_visible(),
            _ => {}
        }
    }

    fn policy(&mut self, action: Action) {
        let pane = &mut self.app.panes[self.app.active];
        match action {
            Action::Hidden => pane.show_hidden = !pane.show_hidden,
            Action::Ignore => {
                pane.ignore = match pane.ignore {
                    IgnoreMode::Dim => IgnoreMode::Hide,
                    IgnoreMode::Hide => IgnoreMode::Off,
                    IgnoreMode::Off => IgnoreMode::Dim,
                }
            }
            Action::Sort => pane.sort.sort = super::policy_menu::next_sort(pane.sort.sort),
            Action::Reverse => pane.sort.reverse = !pane.sort.reverse,
            Action::Group => {
                pane.sort.grouping = match pane.sort.grouping {
                    Grouping::First => Grouping::Last,
                    Grouping::Last => Grouping::Mixed,
                    Grouping::Mixed => Grouping::First,
                }
            }
            _ => {}
        }
        self.app.policy_changed();
        self.capture_policy(action);
    }

    pub(super) fn capture_policy(&mut self, action: Action) {
        self.preferences.capture(&self.app, action);
        self.preferences_changed = true;
    }

    fn layout(&mut self, action: Action, geometry: &Geometry) {
        match action {
            Action::FullPath => super::path_navigation::open(self, geometry),
            Action::TogglePanes => self.toggle_panes(),
            Action::Maximise if self.app.dual => self.maximise(),
            Action::FocusPane if geometry.panes.iter().all(Option::is_some) => {
                self.app.active = 1 - self.app.active;
                self.app.sidebar = self.app.panes[self.app.active].sidebar;
            }
            Action::ToggleSidebar => {
                self.app.sidebar = !self.app.sidebar;
                let pane = &mut self.app.panes[self.app.active];
                pane.sidebar = self.app.sidebar;
                pane.profile_modified = pane.profile.is_some();
                self.preferences.capture(&self.app, action);
                self.preferences_changed = true;
            }
            Action::Metadata => {
                self.app.popup = !self.app.popup;
                self.app.overlay_scroll = 0;
            }
            Action::Help => {
                let open = !self.app.help;
                self.app.close_help();
                self.app.help = open;
            }
            _ => {}
        }
    }

    fn toggle_panes(&mut self) {
        self.app.dual = !self.app.dual;
        self.app.maximized = false;
        self.dragging_divider = false;
        self.app.status = if self.app.dual {
            "Two-pane layout"
        } else {
            "Single-pane layout"
        }
        .into();
    }

    fn maximise(&mut self) {
        self.app.maximized = !self.app.maximized;
        self.dragging_divider = false;
        self.app.status = if self.app.maximized {
            let key = self.app.shortcut(Action::Maximise, "Alt+m");
            format!("Active pane maximised — {key} restores split")
        } else {
            "Split restored".into()
        }
        .into();
    }

    fn count(&mut self, geometry: &Geometry) -> Vec<Request> {
        let mut requests: Vec<_> = self
            .app
            .request_metadata(self.app.active)
            .into_iter()
            .collect();
        if self.app.panes[self.app.active].error.is_some() {
            self.app.status =
                "Refresh or navigate to reload the listing before counting directory contents"
                    .into();
        } else if let Some(request) = self.app.request_totals() {
            requests.push(request);
            self.app.popup |= geometry.sidebar.is_none();
        } else {
            self.app.status = "Select a directory to count its contents".into();
        }
        requests
    }

    fn cancel(&mut self) {
        self.app.cancel_totals();
        if self.app.help || self.app.popup {
            self.app.close_help();
            self.app.popup = false;
        } else {
            self.app.panes[self.app.active].set_filter(String::new());
        }
        self.app.overlay_scroll = 0;
    }

    fn filter_key(&mut self, key: crossterm::event::KeyEvent) {
        let Some((id, _)) = self.filter_before.as_ref() else {
            return;
        };
        let id = *id;
        match key.code {
            KeyCode::Esc => {
                let (_, before) = self.filter_before.take().expect("editing filter");
                self.app.panes[id].set_filter(before);
                self.app.status = "Filter cancelled".into();
            }
            KeyCode::Enter => {
                self.filter_before = None;
                self.app.status = "Filter applied".into();
            }
            _ => {
                let pane = &mut self.app.panes[id];
                let mut text = pane.filter.clone();
                if pane
                    .filter_editor
                    .as_mut()
                    .unwrap()
                    .key(&mut text, key, 4096)
                    == crate::editor::Edit::Changed
                {
                    pane.set_filter(text);
                }
            }
        }
        if self.filter_before.is_none() {
            self.app.panes[id].filter_editor = None;
        }
    }

    fn append_filter(&mut self, text: &str) {
        let Some((id, _)) = self.filter_before.as_ref() else {
            return;
        };
        let pane = &mut self.app.panes[*id];
        let mut query = pane.filter.clone();
        let incoming: String = text.chars().filter(|c| !c.is_control()).collect();
        if pane
            .filter_editor
            .as_mut()
            .unwrap()
            .insert(&mut query, &incoming, 4096)
            == crate::editor::Edit::Changed
        {
            pane.set_filter(query);
        }
    }

    fn metadata_click(&mut self, event: MouseEvent, geometry: &Geometry) -> bool {
        if event.kind == MouseEventKind::Down(MouseButton::Left)
            && let Some(control) = geometry
                .metadata_controls
                .iter()
                .find(|control| control.area.contains((event.column, event.row).into()))
        {
            if control.action == Action::Cancel {
                self.cancel();
                return true;
            }
            if let Some(format) = &mut self.app.metadata_formats[self.app.active] {
                format.toggle(control.action);
            }
            return true;
        }
        false
    }

    fn overlay_mouse(&mut self, event: MouseEvent, geometry: &Geometry) -> bool {
        if self.metadata_click(event, geometry) {
            return true;
        }
        if self.app.profile_menu.is_some() {
            if let Some(shell) = &geometry.menu_layout {
                super::profiles::mouse(self, event, shell);
            }
            return true;
        }
        if self.app.view_menu.is_some() {
            super::view::mouse(self, event, geometry);
            return true;
        }
        if self.app.help || self.app.popup {
            super::scroll::wheel(
                &mut self.app.overlay_scroll,
                event.kind,
                geometry.overlay_scroll_limit,
            );
            return true;
        }
        if geometry
            .sidebar
            .is_some_and(|area| area.contains((event.column, event.row).into()))
        {
            super::scroll::wheel(
                &mut self.app.metadata_scroll,
                event.kind,
                geometry.metadata_scroll_limit,
            );
            return true;
        }
        super::notifications::status_click(self, &Event::Mouse(event), geometry)
    }

    fn mouse(&mut self, event: MouseEvent, geometry: &Geometry, now: Duration) -> Vec<Request> {
        if self.overlay_mouse(event, geometry) {
            return Vec::new();
        }
        if super::divider::mouse(self, event, geometry) {
            return Vec::new();
        }
        self.app.path_pointer = Some((event.column, event.row));
        if geometry.footer.contains((event.column, event.row).into())
            && event.kind == MouseEventKind::Down(MouseButton::Left)
        {
            let Some(action) = geometry.footer_controls.iter().find_map(|control| {
                control
                    .area
                    .contains((event.column, event.row).into())
                    .then_some(control.action)
            }) else {
                return Vec::new();
            };
            return self.dispatch(action, geometry);
        }
        let Some(id) = geometry.panes.iter().position(|area| {
            area.is_some_and(|area| area.contains((event.column, event.row).into()))
        }) else {
            return Vec::new();
        };
        let height = page_height(geometry, id);
        match event.kind {
            MouseEventKind::ScrollDown => self.app.panes[id].move_cursor(1, height),
            MouseEventKind::ScrollUp => self.app.panes[id].move_cursor(-1, height),
            MouseEventKind::Down(MouseButton::Left) => {
                return self.click(id, event, geometry, now);
            }
            _ => {}
        }
        Vec::new()
    }
}

pub(super) fn page_height(geometry: &Geometry, pane: usize) -> usize {
    geometry.listing_rows[pane].max(1)
}

fn unavailable(app: &App, action: Action) -> Option<&'static str> {
    super::remote::blocked(app, action).or(match action {
        Action::Viewer => Some("The file viewer is not available yet."),
        Action::Editor => Some("The file editor is not available yet."),
        Action::Path | Action::Zoxide | Action::OppositeZoxide | Action::ExitDirectory => {
            Some("This navigation command is not available yet.")
        }
        _ => None,
    })
}
