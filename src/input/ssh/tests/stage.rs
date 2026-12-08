use super::*;
use crossterm::event::{MouseEvent, MouseEventKind};
use std::time::Duration;

const AREA: Rect = Rect::new(0, 0, 80, 24);

fn left_press(column: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row: 14,
        modifiers: KeyModifiers::NONE,
    })
}

fn password_form() -> Controller {
    let mut controller = opener();
    let dialog = controller.app.ssh_dialog.as_mut().unwrap();
    dialog.method = Method::Password;
    dialog.endpoint = "user@host".into();
    dialog.append_secret("fixture password", LIMIT);
    controller
}

fn trust_offer(controller: &mut Controller) -> tokio::sync::oneshot::Receiver<bool> {
    let (reply, result) = tokio::sync::oneshot::channel();
    controller
        .app
        .ssh_dialog
        .as_mut()
        .unwrap()
        .show_offer(crate::ssh::dialog::Offer::Trust(
            crate::ssh::dialog::Challenge {
                identity: "host".into(),
                endpoint: "user@host:22".into(),
                algorithm: "ssh-ed25519".into(),
                fingerprint: "SHA256:fixture".into(),
            },
            reply,
        ));
    result
}

#[test]
fn mouse_gesture_from_previous_stage_cannot_confirm_host_trust() {
    use tokio::sync::oneshot::error::TryRecvError::Empty;

    let mut controller = password_form();
    let form = crate::ui::geometry(&controller.app, AREA);
    controller.handle(left_press(29), &form, Duration::ZERO);
    assert!(controller.ssh_request.take().is_some());
    let mut decision = trust_offer(&mut controller);
    let offer = crate::ui::geometry(&controller.app, AREA);
    controller.handle(left_press(29), &offer, Duration::from_millis(120));
    assert_eq!(decision.try_recv(), Err(Empty));
    controller.handle(left_press(33), &offer, Duration::from_millis(240));
    assert_eq!(decision.try_recv(), Err(Empty));
    controller.handle(left_press(33), &form, Duration::from_millis(600));
    assert_eq!(decision.try_recv(), Err(Empty));
    controller.handle(left_press(33), &offer, Duration::from_millis(700));
    assert_eq!(decision.try_recv(), Ok(true));
}

async fn authentication_round(
    controller: &mut Controller,
) -> tokio::task::JoinHandle<Vec<russh::CryptoVec>> {
    let (offer, mut incoming) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(async move {
        crate::ssh::dialog::Round::ask(
            &offer,
            "user@host:22".into(),
            String::new(),
            String::new(),
            vec![russh::client::Prompt {
                prompt: "Answer:".into(),
                echo: false,
            }],
        )
        .await
        .unwrap()
    });
    controller
        .app
        .ssh_dialog
        .as_mut()
        .unwrap()
        .show_offer(incoming.recv().await.unwrap());
    task
}

#[tokio::test]
async fn adjacent_authentication_rounds_require_fresh_input() {
    let mut controller = password_form();
    press(&mut controller, KeyCode::Enter, KeyModifiers::NONE);
    let first = authentication_round(&mut controller).await;
    input(&mut controller, Event::Paste("first".into()));
    let old_layout = crate::ui::geometry(&controller.app, AREA);
    let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    controller.handle(enter.clone(), &old_layout, Duration::from_millis(100));
    assert_eq!(first.await.unwrap()[0].as_ref(), b"first");

    let second = authentication_round(&mut controller).await;
    let layout = crate::ui::geometry(&controller.app, AREA);
    controller.handle(enter.clone(), &layout, Duration::from_millis(180));
    controller.handle(
        Event::Paste("old".into()),
        &old_layout,
        Duration::from_millis(200),
    );
    assert!(controller.app.ssh_dialog.as_ref().unwrap().round.is_some());
    controller.handle(
        Event::Paste("second".into()),
        &layout,
        Duration::from_millis(220),
    );
    controller.handle(enter, &layout, Duration::from_millis(240));
    assert_eq!(second.await.unwrap()[0].as_ref(), b"second");
}

#[tokio::test]
async fn held_enter_cannot_answer_a_new_round_before_release() {
    let mut controller = password_form();
    press(&mut controller, KeyCode::Enter, KeyModifiers::NONE);
    let reply = authentication_round(&mut controller).await;
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        input(
            &mut controller,
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                kind,
            )),
        );
        assert!(controller.app.ssh_dialog.as_ref().unwrap().round.is_some());
    }
    press(&mut controller, KeyCode::Enter, KeyModifiers::NONE);
    assert!(reply.await.unwrap()[0].is_empty());
}

#[test]
fn enter_on_new_host_verification_keeps_cancel_selected() {
    let mut controller = password_form();
    press(&mut controller, KeyCode::Enter, KeyModifiers::NONE);
    assert!(controller.ssh_request.take().is_some());
    let mut decision = trust_offer(&mut controller);
    let offer = crate::ui::geometry(&controller.app, AREA);
    controller.handle(
        Event::Key(KeyEvent::new_with_kind(
            KeyCode::Tab,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        )),
        &offer,
        Duration::from_millis(100),
    );
    assert_eq!(controller.app.ssh_dialog.as_ref().unwrap().choice, 2);
    controller.handle(
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        &offer,
        Duration::from_millis(200),
    );
    assert!(controller.app.ssh_dialog.is_none());
    assert!(matches!(
        decision.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
}
