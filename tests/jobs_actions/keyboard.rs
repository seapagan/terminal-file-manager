use super::*;
use terminal_file_manager::operations::{Dialog, Intent};

#[test]
fn suspended_dialog_blocks_retry_and_enter_while_jobs_keep_their_other_actions() {
    let (_root, app) = fixture();
    let mut controller = Controller::new(
        app,
        Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    );
    controller.app.operations.cursor = 2;
    controller.app.operations.suspended_dialog = Some(Box::new((Dialog::Exit { save: false }, 0)));
    let geometry = ui::geometry(&controller.app, Rect::new(0, 0, 120, 30));

    send(&mut controller, &geometry, KeyCode::Char('R'));
    send(&mut controller, &geometry, KeyCode::Enter);
    assert!(controller.app.operations.show_history);
    assert!(controller.app.operations.suspended_dialog.is_some());
    assert!(controller.app.operations.outbox.is_empty());

    send(&mut controller, &geometry, KeyCode::Char('j'));
    send(&mut controller, &geometry, KeyCode::Char('j'));
    assert_eq!(controller.app.operations.cursor, 4);
    send(&mut controller, &geometry, KeyCode::Char('X'));
    assert!(matches!(
        controller.app.operations.outbox.pop(),
        Some(Intent::Reconcile(4))
    ));

    send(&mut controller, &geometry, KeyCode::Char('j'));
    send(&mut controller, &geometry, KeyCode::Char('C'));
    assert!(matches!(
        controller.app.operations.outbox.pop(),
        Some(Intent::Cancel(5))
    ));
    send(&mut controller, &geometry, KeyCode::Esc);
    assert!(!controller.app.operations.show_history);
    assert!(matches!(
        controller.app.operations.dialog,
        Some(Dialog::Exit { save: false })
    ));
}

pub(super) fn assert_enter_opens_conflict(c: &mut Controller) {
    c.app.operations.waiting_exit = None;
    c.app.operations.cursor = 5;
    c.app.operations.outbox.clear();
    let g = draw(&c.app, (80, 24), ColorLevel::NoColor).1;
    send(c, &g, KeyCode::Enter);
    assert!(!c.app.operations.show_history);
    assert_eq!(c.app.operations.conflicts.front().unwrap().id, 5);
    assert!(c.app.operations.outbox.is_empty());
}
