mod destination_name;

use super::{
    Controller,
    operation_mutation::{REMOTE_DIRECTORY_RENAME_DISABLED, remote_directory_rename},
};
use crate::{
    app::Request,
    operations::{
        Decision, Dialog, Event as JobEvent, Intent, Job, JobState, PendingConflict, Update,
    },
    ui::Geometry,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};

impl Controller {
    /// Install a job identity after the queue accepts exactly this frozen plan.
    pub fn register_operation(
        &mut self,
        id: u64,
        mut plan: crate::operations::Plan,
        options: crate::operations::Options,
        retry_of: Option<u64>,
    ) {
        if plan.operation == crate::operations::Operation::CreateFile
            && let Some(path) = &plan.destination
        {
            let pane = *plan.originating_pane.get_or_insert(self.app.active);
            self.app.panes[pane].track_creation(id, path.clone());
        }
        self.app.operations.history.push(Job {
            presentation: None,
            retry_eligible: false,
            id,
            plan,
            options,
            state: JobState::Queued,
            record: None,
            progress: None,
            started: self.app.now,
            finished: None,
            retry_of,
        });
        self.app.operations.cursor = self.app.operations.history.len() - 1;
        self.app.status = format!(
            "Job {id} queued — {} for jobs",
            self.app.shortcut_hint(super::Action::Jobs, "F9")
        )
        .into();
    }

    /// Worker outcomes remain tied to their job even after pane navigation changes.
    pub fn complete_operation(&mut self, update: Update) -> Vec<Request> {
        match update {
            Update::Preview { id, plan } => {
                self.complete_preview(id, *plan);
            }
            Update::TrashUnavailable { id, reason } => {
                super::operation_trash::complete_unavailable(&mut self.app, id, reason);
            }
            Update::Started { id } => {
                self.start_operation(id);
            }
            Update::Progress { id, event } => {
                if let Some(job) = self
                    .app
                    .operations
                    .history
                    .iter_mut()
                    .find(|job| job.id == id)
                {
                    job.progress = Some(event);
                }
            }
            Update::Conflict { id, event, reply } => {
                if self.app.operations.conflicts.is_empty()
                    && !self.app.operations.show_history
                    && self.app.operations.dialog.is_none()
                {
                    self.app.operations.scroll = 0;
                }
                self.app.operations.conflicts.push_back(PendingConflict {
                    id,
                    event,
                    reply,
                    all: false,
                    choice: 0,
                });
            }
            Update::Finished { id, record } => {
                return self.finish_operation(id, record);
            }
        }
        Vec::new()
    }

    fn complete_preview(&mut self, id: u64, plan: crate::operations::Plan) {
        if let Some(Dialog::Operation(dialog)) = self.app.operations.dialog_mut()
            && dialog.preview_id == Some(id)
        {
            super::operation_trash::install_preview(&self.app.panes, self.app.active, dialog, plan);
        }
    }

    fn start_operation(&mut self, id: u64) {
        if let Some(job) = self
            .app
            .operations
            .history
            .iter_mut()
            .find(|job| job.id == id)
        {
            job.state = JobState::Running;
            if job.record.is_none() {
                job.started = self.app.now;
            }
        }
    }

    fn finish_operation(&mut self, id: u64, record: crate::operations::Record) -> Vec<Request> {
        if self.failed_preview(id, &record) {
            return Vec::new();
        }
        self.app
            .operations
            .conflicts
            .retain(|conflict| conflict.id != id);
        if let Some(job) = self
            .app
            .operations
            .history
            .iter_mut()
            .find(|job| job.id == id)
        {
            job.finish(record, self.app.now);
            let severity = match job.state {
                JobState::Completed => crate::operations::NoticeSeverity::Success,
                JobState::Failed | JobState::Unknown | JobState::Critical => {
                    crate::operations::NoticeSeverity::Error
                }
                _ => crate::operations::NoticeSeverity::Warning,
            };
            let success = job.state == JobState::Completed;
            self.app.status = crate::app::Status::Notice {
                text: notification_summary(job),
                severity,
            };
            for pane in &mut self.app.panes {
                pane.finish_creation(id, success);
            }
            self.app.notifications.record_job(
                self.app.status.to_string(),
                self.app.now,
                severity,
                job,
            );
            let touched = job
                .plan
                .approved_sftp_route()
                .map(|_| std::array::from_fn(|id| touches_pane(&job.plan, &self.app.panes[id])));
            super::operations::check_exit(self);
            return refresh(self, touched);
        }
        Vec::new()
    }
    fn failed_preview(&mut self, id: u64, record: &crate::operations::Record) -> bool {
        if let Some(Dialog::Operation(dialog)) = self.app.operations.dialog_mut()
            && dialog.preview_id == Some(id)
        {
            dialog.ready = false;
            let detail = record
                .entries
                .first()
                .map_or_else(|| "Preview cancelled".into(), |entry| entry.detail.clone());
            let message = format!("Preview unavailable; confirmation disabled: {detail}");
            dialog.error = Some(detail);
            self.app
                .notify(crate::notifications::Severity::Error, message);
            return true;
        }
        false
    }
}

fn notification_summary(job: &Job) -> String {
    let summary = crate::operations::summary(job);
    if job.plan.operation.creates_entry() {
        job.plan
            .destination
            .as_ref()
            .map_or(summary.clone(), |path| {
                format!(
                    "{}: {summary} ({})",
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy(),
                    path.display()
                )
            })
    } else {
        summary
    }
}

fn touches_pane(plan: &crate::operations::Plan, pane: &crate::app::Pane) -> bool {
    if pane.is_remote() {
        return pane.sftp_operation_refresh(plan);
    }
    let directory = pane
        .pending_navigation()
        .or_else(|| pane.native_path().map(|path| path.as_path()));
    let Some(directory) = directory else {
        return false;
    };
    plan.operands.iter().any(|entry| {
        let Ok((source, destination)) = plan.operation_paths(entry) else {
            return false;
        };
        let touches = |path: &crate::operations::OperationPath| {
            path.as_local()
                .is_some_and(|path| path.starts_with(directory) || directory.starts_with(path))
        };
        destination.as_ref().is_some_and(touches)
            || (plan.operation == crate::operations::Operation::Move && touches(&source))
    })
}

fn refresh(controller: &mut Controller, touched: Option<[bool; 2]>) -> Vec<Request> {
    let mut requests = Vec::new();
    for id in 0..2 {
        let pane = &controller.app.panes[id];
        if !touched.map_or_else(
            || {
                !pane.is_remote()
                    && (id == controller.app.active || pane.context != 0 || pane.pending.is_some())
            },
            |touched| touched[id],
        ) {
            continue;
        }
        if let Some(request) = controller.app.request_refresh(id) {
            requests.push(request);
        }
    }
    requests
}

pub(super) fn handle(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    let owns_input =
        controller.app.operations.show_history || !controller.app.operations.conflicts.is_empty();
    if owns_input && conflict_click(controller, event, geometry) {
        return true;
    }
    if destination_name::active(&controller.app.operations) {
        destination_name::handle(controller, event);
        return true;
    }
    let Event::Key(key) = event else {
        return owns_input;
    };
    if key.kind != KeyEventKind::Press {
        return owns_input;
    }
    if controller.app.operations.show_history {
        history_key(controller, key.code);
        return true;
    }
    if !controller.app.operations.conflicts.is_empty() {
        conflict_key(controller, key.code, geometry);
        return true;
    }
    false
}

fn conflict_click(controller: &mut Controller, event: &Event, geometry: &Geometry) -> bool {
    if let Event::Mouse(mouse) = event
        && mouse.kind == MouseEventKind::Down(MouseButton::Left)
    {
        if let Some(target) = geometry.operation_target(mouse.column, mouse.row) {
            return super::operations::activate_control(controller, target, geometry);
        }
        true
    } else {
        false
    }
}

fn history_key(controller: &mut Controller, key: KeyCode) {
    let state = &mut controller.app.operations;
    if navigate_history(state, key) {
        return;
    }
    match key {
        KeyCode::Esc | KeyCode::F(9) => state.show_history = false,
        KeyCode::Enter if state.suspended_dialog.is_none() => open_conflict(state),
        KeyCode::Char(key) => request_history_action(state, key),
        _ => {}
    }
}

fn navigate_history(state: &mut crate::operations::State, key: KeyCode) -> bool {
    match key {
        KeyCode::Up | KeyCode::Char('k') => {
            state.cursor = state.cursor.saturating_sub(1);
            state.scroll = 0;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.cursor = (state.cursor + 1).min(state.history.len().saturating_sub(1));
            state.scroll = 0;
        }
        KeyCode::Char('e' | 'E') => {
            state.jobs_evidence = !state.jobs_evidence;
            state.scroll = 0;
        }
        KeyCode::PageUp => state.scroll = state.scroll.saturating_sub(8),
        KeyCode::PageDown => state.scroll = state.scroll.saturating_add(8),
        _ => return false,
    }
    true
}

fn request_history_action(state: &mut crate::operations::State, key: char) {
    let Some(job) = state.history.get(state.cursor) else {
        return;
    };
    let intent = match key.to_ascii_lowercase() {
        'r' => {
            (state.suspended_dialog.is_none() && state.waiting_exit.is_none() && job.can_retry())
                .then_some(Intent::Retry(job.id))
        }
        'c' => job.active().then_some(Intent::Cancel(job.id)),
        'x' => (state.waiting_exit.is_none() && job.can_reconcile())
            .then_some(Intent::Reconcile(job.id)),
        _ => None,
    };
    state.outbox.extend(intent);
}

fn open_conflict(state: &mut crate::operations::State) {
    if let Some(job) = state.history.get(state.cursor)
        && let Some(index) = state
            .conflicts
            .iter()
            .position(|conflict| conflict.id == job.id)
        && let Some(conflict) = state.conflicts.remove(index)
    {
        state.conflicts.push_front(conflict);
    }
    state.show_history = false;
    state.scroll = 0;
}

fn conflict_key(controller: &mut Controller, key: KeyCode, geometry: &Geometry) {
    if key == KeyCode::F(9) {
        controller.app.operations.show_history = true;
        controller.app.operations.jobs_evidence = false;
        controller.app.operations.scroll = 0;
        return;
    }
    let state = &mut controller.app.operations;
    let Some(front) = state.conflicts.front() else {
        return;
    };
    let rename_directory = remote_directory_rename(state, front);
    let conflict = state.conflicts.front_mut().expect("pending conflict");
    let Some(decision) = choose(conflict, key, geometry, rename_directory) else {
        return;
    };
    if let Some(reason) = disabled(&conflict.event, &decision, rename_directory) {
        controller.app.status = reason.into();
        return;
    }
    if !visible_decision(geometry, &decision) {
        controller.app.status =
            "Enlarge the terminal to review the conflict before replacing".into();
        return;
    }
    let decision = if conflict.all && !matches!(decision, Decision::Cancel) {
        Decision::All(Box::new(decision))
    } else {
        decision
    };
    let _ = conflict.reply.try_send(decision);
    controller.app.operations.conflicts.pop_front();
    controller.app.operations.scroll = 0;
}

fn choose(
    conflict: &mut PendingConflict,
    key: KeyCode,
    geometry: &Geometry,
    rename_directory: bool,
) -> Option<Decision> {
    Some(match key {
        KeyCode::Up | KeyCode::Left => {
            advance(conflict, -1, geometry, rename_directory);
            return None;
        }
        KeyCode::Down | KeyCode::Right => {
            advance(conflict, 1, geometry, rename_directory);
            return None;
        }
        KeyCode::Char('a' | 'A') if !conflict.event.destination_is_protected() => {
            conflict.all = !conflict.all;
            return None;
        }
        KeyCode::Char('s' | 'S') => Decision::Skip,
        KeyCode::Char('r' | 'R') => Decision::Replace,
        KeyCode::Char('k' | 'K') => Decision::KeepBoth,
        KeyCode::Char('n' | 'N') => Decision::Newer,
        KeyCode::Esc => Decision::Cancel,
        KeyCode::Enter => selected(conflict.choice),
        _ => return None,
    })
}

fn advance(
    conflict: &mut PendingConflict,
    direction: isize,
    geometry: &Geometry,
    rename_directory: bool,
) {
    let mut choice = conflict.choice.min(4);
    loop {
        let next = (choice as isize + direction).clamp(0, 4) as usize;
        if next == choice {
            return;
        }
        choice = next;
        if disabled(&conflict.event, &selected(choice), rename_directory).is_none()
            && visible_decision(geometry, &selected(choice))
        {
            conflict.choice = choice;
            return;
        }
    }
}

fn visible_decision(geometry: &Geometry, decision: &Decision) -> bool {
    match decision {
        Decision::Replace => geometry.operation_enabled(KeyCode::Char('r')),
        Decision::Newer => geometry.operation_enabled(KeyCode::Char('n')),
        _ => true,
    }
}

fn disabled(event: &JobEvent, decision: &Decision, rename_directory: bool) -> Option<&'static str> {
    if event.destination_is_protected() && matches!(decision, Decision::Replace | Decision::Newer) {
        return Some("This job already published the destination. Choose Keep both or Skip.");
    }
    if rename_directory && matches!(decision, Decision::Replace | Decision::Newer) {
        return Some(REMOTE_DIRECTORY_RENAME_DISABLED);
    }
    if let JobEvent::Conflict {
        source,
        destination,
        newer_available,
        ..
    } = event
    {
        if matches!(decision, Decision::Newer) && !newer_available {
            return Some(
                "Newer needs modification times on both entries and matching entry types; choose another action",
            );
        }
        if matches!(decision, Decision::Replace)
            && source.may_recurse() != destination.may_recurse()
        {
            return Some(
                "Cannot replace a file with a folder or a folder with a file; choose Keep both or Skip",
            );
        }
    }
    None
}

fn selected(choice: usize) -> Decision {
    match choice {
        1 => Decision::Replace,
        2 => Decision::KeepBoth,
        3 => Decision::Newer,
        4 => Decision::Cancel,
        _ => Decision::Skip,
    }
}

#[cfg(test)]
mod tests {
    mod rename_conflict;
    use super::*;
    use crate::{app::App, fs, input::Bindings};

    #[test]
    fn operation_refresh_leaves_an_unloaded_inactive_pane_unscheduled() {
        let root = tempfile::tempdir().unwrap();
        let snapshot =
            fs::list(root.path(), &fs::IgnoreContext::isolated(), &false.into()).unwrap();
        let mut app = App::new(root.path().into());
        app.complete_listing(0, 1, Ok(snapshot.clone()));
        let mut controller = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Default::default(),
        );
        let requests = refresh(&mut controller, None);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].pane, 0);
        controller.app.complete_listing(1, 1, Ok(snapshot));
        assert!(controller.app.take_refresh(1).is_none());
    }

    #[test]
    fn operation_refresh_retries_a_loaded_but_unverified_inactive_context() {
        let root = tempfile::tempdir().unwrap();
        let mut snapshot =
            fs::list(root.path(), &fs::IgnoreContext::isolated(), &false.into()).unwrap();
        snapshot.directory = None;
        let mut app = App::new(root.path().into());
        app.complete_listing(1, 1, Ok(snapshot));
        let mut controller = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Default::default(),
        );
        let requests = refresh(&mut controller, None);
        assert!(requests.iter().any(|request| request.pane == 1));
        assert!(controller.app.panes[1].error.is_some());
    }
}
