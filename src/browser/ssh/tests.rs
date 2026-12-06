use super::*;
use crate::ssh::dialog::{Auth, Dialog, Field, Method, Round};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::time::Duration;

fn handle(controller: &mut Controller, event: Event) {
    let geometry = crate::ui::geometry(&controller.app, ratatui::layout::Rect::new(0, 0, 100, 24));
    controller.handle(event, &geometry, Duration::ZERO);
}

fn key(controller: &mut Controller, code: KeyCode) {
    handle(
        controller,
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
    );
}

async fn reject_prompted_login(controller: &mut Controller, method: Method, reconnect: bool) {
    let mut dialog = Dialog::default();
    dialog.connecting = true;
    dialog.reconnect = reconnect;
    dialog.method = method;
    dialog.endpoint = "user@host:22".into();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let round = tokio::spawn(async move {
        Round::ask(
            &sender,
            "user@host:22".into(),
            "Challenge".into(),
            String::new(),
            vec![russh::client::Prompt {
                prompt: "Answer:".into(),
                echo: false,
            }],
        )
        .await
        .unwrap()
    });
    dialog.show_offer(receiver.recv().await.unwrap());
    controller.app.ssh_dialog = Some(dialog);
    handle(controller, Event::Paste("incorrect".into()));
    key(controller, KeyCode::Enter);
    assert_eq!(round.await.unwrap()[0].as_ref(), b"incorrect");
    tokio::task::block_in_place(|| {
        let mut pool = Pool::new(crate::fs::IgnoreContext::isolated()).unwrap();
        assert!(complete(
            controller,
            &mut pool,
            Err("Authentication rejected".into())
        ));
    });
}

fn controller() -> Controller {
    Controller::new(
        crate::app::App::new("prompt-focus".into()),
        crate::input::Bindings::new(&Default::default()).unwrap(),
        Default::default(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_automatic_password_returns_to_editable_form() {
    let mut controller = controller();
    reject_prompted_login(&mut controller, Method::Automatic, false).await;
    assert_eq!(
        controller.app.ssh_dialog.as_ref().unwrap().focus,
        Field::Endpoint
    );
    key(&mut controller, KeyCode::Char('x'));
    handle(&mut controller, Event::Paste("y".into()));
    assert_eq!(
        controller.app.ssh_dialog.as_ref().unwrap().endpoint,
        "user@host:22xy"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_keyboard_interactive_can_change_method_or_retry_reconnect() {
    let mut controller = controller();
    reject_prompted_login(&mut controller, Method::Interactive, false).await;
    assert_eq!(
        controller.app.ssh_dialog.as_ref().unwrap().focus,
        Field::Endpoint
    );
    key(&mut controller, KeyCode::Tab);
    key(&mut controller, KeyCode::Right);
    key(&mut controller, KeyCode::Enter);
    assert!(matches!(
        controller.ssh_request.take().unwrap().auth,
        Auth::Agent
    ));

    reject_prompted_login(&mut controller, Method::Interactive, true).await;
    assert_eq!(
        controller.app.ssh_dialog.as_ref().unwrap().focus,
        Field::Button(0)
    );
    key(&mut controller, KeyCode::Enter);
    assert!(matches!(
        controller.ssh_request.take().unwrap().auth,
        Auth::Interactive
    ));
}
