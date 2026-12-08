use super::*;

#[test]
fn control_c_exits_safely_while_the_ssh_dialogue_is_open() {
    let mut c = opener();
    assert!(c.app.ssh_dialog.is_some());
    press(&mut c, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(c.quit);
    assert!(!c.save_session);
    assert!(c.app.ssh_dialog.is_none());
    assert!(c.ssh_request.is_none());
}
