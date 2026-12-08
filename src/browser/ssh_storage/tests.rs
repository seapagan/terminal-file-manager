use super::*;
use crate::{
    app::App,
    fs::IgnoreContext,
    input::Bindings,
    ssh::{
        dialog::Dialog,
        endpoint::Endpoint,
        history::{History, Recent},
    },
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[test]
fn failed_history_write_is_reported_once_through_the_browser() {
    let root = tempfile::tempdir().unwrap();
    let history_path = root.path().join("ssh-history");
    std::fs::create_dir(&history_path).unwrap();
    let mut controller = Controller::new(
        App::new(".".into()),
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.start_ssh_storage(Some(root.path().join("config.toml")));
    controller.ssh_history_update = Some(Recent::Manual(Endpoint::parse("test@host").unwrap()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while controller.app.notifications.history.len() < 2 {
        assert!(
            Instant::now() < deadline,
            "storage failure did not reach the browser"
        );
        collect(&mut controller, &mut pool);
        std::thread::yield_now();
    }
    let history = &controller.app.notifications.history;
    assert!(history[0].text.contains("read recent SSH hosts"));
    assert!(history[1].text.contains("save recent SSH hosts"));
    assert!(!collect(&mut controller, &mut pool));
    pool.finish_ssh_storage().unwrap();
    assert_eq!(std::fs::read_dir(history_path).unwrap().count(), 0);
}

#[test]
fn a_stalled_write_allows_escape_and_its_result_does_not_replace_the_new_dialogue() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (worker, started, release) = stalled_worker(&runtime);
    let mut pool = Pool::new(IgnoreContext::default()).unwrap();
    let mut controller = Controller::new(
        App::new(".".into()),
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    let receipt = Arc::new(());
    let mut dialog = Dialog::default();
    dialog.save_pending = Some(receipt.clone());
    controller.app.ssh_dialog = Some(dialog);
    controller.ssh_profile_change = Some(Command::Edit(
        Box::new(crate::ssh::dialog::HostChange::History(
            crate::ssh::history::Change::Use(Recent::Manual(
                Endpoint::parse("saved@example.org").unwrap(),
            )),
        )),
        receipt,
    ));
    pool.ssh_storage = Some(worker);
    collect(&mut controller, &mut pool);
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!collect(&mut controller, &mut pool));
    assert!(controller.app.ssh_history.entries().is_empty());

    reopen_with_pending_save(&mut controller);
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while controller.app.ssh_history.entries().is_empty() {
        assert!(Instant::now() < deadline, "ordered worker did not finish");
        collect(&mut controller, &mut pool);
        std::thread::yield_now();
    }
    let replacement = controller.app.ssh_dialog.as_ref().unwrap();
    assert!(replacement.save_pending.is_some());
    assert!(replacement.hosts.is_none());
    assert_eq!(replacement.endpoint, "replacement@example.org");
}

#[test]
fn a_full_storage_queue_reports_the_unscheduled_edit_and_keeps_the_form_open() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (mut worker, started, release) = stalled_worker(&runtime);
    assert!(worker.submit(Command::Load).is_ok());
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let admitted = (0..64)
        .take_while(|_| worker.submit(Command::Load).is_ok())
        .count();
    assert!(
        (1..64).contains(&admitted),
        "storage admission must be bounded"
    );

    let mut pool = Pool::new(IgnoreContext::isolated()).unwrap();
    pool.ssh_storage = Some(worker);
    let mut controller = Controller::new(
        App::new(".".into()),
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    let receipt = Arc::new(());
    let mut dialog = Dialog::default();
    dialog.endpoint = "edit@example.org".into();
    dialog.save_pending = Some(receipt.clone());
    controller.app.ssh_dialog = Some(dialog);
    controller.ssh_profile_change = Some(Command::Edit(
        Box::new(crate::ssh::dialog::HostChange::History(
            crate::ssh::history::Change::Use(Recent::Manual(
                Endpoint::parse("edit@example.org").unwrap(),
            )),
        )),
        receipt,
    ));
    assert!(collect(&mut controller, &mut pool));
    let dialog = controller.app.ssh_dialog.as_ref().unwrap();
    assert!(dialog.save_pending.is_none());
    assert!(dialog.hosts.is_none());
    assert_eq!(dialog.endpoint, "edit@example.org");
    assert!(controller.app.ssh_history.entries().is_empty());
    assert_eq!(controller.app.notifications.history.len(), 1);
    assert!(
        controller.app.notifications.history[0]
            .text
            .contains("This change was not started")
    );
    assert!(!collect(&mut controller, &mut pool));
    pool.finish_ssh_storage().unwrap();
    release.send(()).unwrap();
}

fn stalled_worker(
    runtime: &tokio::runtime::Runtime,
) -> (Worker, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = std::sync::Mutex::new(Some(gate));
    let worker = Worker::with_store(runtime, move |_| {
        entered.send(()).unwrap();
        gate.lock()
            .unwrap()
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let mut history = History::default();
        history.record(Recent::Manual(
            Endpoint::parse("saved@example.org").unwrap(),
        ));
        Update {
            history: Some(history),
            ..Update::default()
        }
    });
    (worker, started, release)
}

fn reopen_with_pending_save(controller: &mut Controller) {
    let geometry = crate::ui::geometry(&controller.app, Rect::new(0, 0, 100, 24));
    for (key, modifiers) in [
        (KeyCode::Esc, KeyModifiers::NONE),
        (KeyCode::Char('s'), KeyModifiers::ALT),
    ] {
        controller.handle(
            Event::Key(KeyEvent::new(key, modifiers)),
            &geometry,
            Duration::ZERO,
        );
    }
    let replacement = controller.app.ssh_dialog.as_mut().unwrap();
    replacement.endpoint = "replacement@example.org".into();
    replacement.save_pending = Some(Arc::new(()));
}
