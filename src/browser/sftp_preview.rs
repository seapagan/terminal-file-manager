use crate::{app::App, settings::Configuration, ssh::Session, startup::Startup};
use russh_sftp::{
    client::fs::{DirEntry, ReadDir},
    protocol::SftpString,
};

/// Open the browser on the current local directory and a live read-only SFTP pane.
///
/// # Errors
/// Reports local startup, terminal, or configuration errors.
pub fn run_sftp_preview(
    session: Session,
    path: SftpString,
    entries: ReadDir,
) -> Result<(), String> {
    let mut config = Configuration::open()?;
    let settings = config.preferences();
    // An explicit local path bypasses navigation-session restoration.
    let local = Startup {
        paths: vec![".".into()],
        two_panes: true,
        ..Default::default()
    };
    let mut app = local.prepare(&settings)?;
    super::require_terminal()?;
    install(&mut app, &session, path, entries)?;
    super::browse(app, settings, &mut config, Some(session))
}

fn install(
    app: &mut App,
    session: &Session,
    path: SftpString,
    entries: impl Iterator<Item = DirEntry>,
) -> Result<(), String> {
    let endpoint = session
        .direct_endpoint()
        .ok_or("SSH preview requires a direct connection")?;
    app.install_sftp(1, path, entries, endpoint, session.filesystem_identity());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::{Action, Bindings, Controller},
        settings::Settings,
        ui,
    };
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    use russh::{
        keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
        server,
    };
    use std::sync::Arc;
    use tokio::net::TcpListener;

    struct PasswordPeer;

    impl server::Handler for PasswordPeer {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            user: &str,
            password: &str,
        ) -> Result<server::Auth, Self::Error> {
            assert_eq!((user, password), ("preview", "fixture"));
            Ok(server::Auth::Accept)
        }
    }

    #[tokio::test]
    async fn preview_preserves_the_authenticated_endpoint_for_browser_actions() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[14; 32]));
        let public = key.public_key().clone();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = Arc::new(server::Config {
                keys: vec![key],
                ..Default::default()
            });
            server::run_stream(config, stream, PasswordPeer)
                .await
                .unwrap()
                .await
                .unwrap();
        });
        let session = Session::connect(
            "127.0.0.1",
            port,
            "preview",
            public,
            crate::ssh::Credentials::Password("fixture"),
        )
        .await
        .unwrap();
        check_preview(&session, port);
        session.disconnect().await.unwrap();
        peer.await.unwrap();
    }

    fn check_preview(session: &Session, port: u16) {
        let mut app = App::new("/local".into());
        install(
            &mut app,
            session,
            "/preview folder".into(),
            std::iter::empty(),
        )
        .unwrap();
        app.install_sftp(
            0,
            "/other".into(),
            std::iter::empty(),
            session.direct_endpoint().unwrap(),
            session.filesystem_identity(),
        );
        assert!(app.panes[1].shares_sftp_context(&app.panes[0]));
        app.active = 1;
        let mut c = Controller::new(
            app,
            Bindings::new(&Default::default()).unwrap(),
            Settings::default(),
        );
        let geometry = ui::geometry(&c.app, Rect::new(0, 0, 112, 30));
        for character in ['y', 'c', 'u'] {
            c.handle(
                Event::Key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE)),
                &geometry,
                Default::default(),
            );
        }
        assert_eq!(
            c.path_copy_request.take().unwrap().prepare().unwrap(),
            format!("sftp://preview@127.0.0.1:{port}/preview%20folder")
        );
        c.dispatch(Action::ConnectSsh, &geometry);
        let dialog = c.app.ssh_dialog.take().unwrap();
        let endpoint = format!("preview@127.0.0.1:{port}");
        assert_eq!(dialog.connected.unwrap().to_string(), endpoint);
        verify_host_metadata(&mut c, &geometry, &endpoint);
    }

    fn verify_host_metadata(c: &mut Controller, geometry: &ui::Geometry, endpoint: &str) {
        c.dispatch(Action::Metadata, geometry);
        let mut terminal = Terminal::new(TestBackend::new(112, 30)).unwrap();
        let theme = crate::color::Theme::new(colored_text::ColorLevel::NoColor);
        terminal
            .draw(|frame| {
                ui::render(frame, &c.app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let rendered: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(rendered.contains("SSH host"));
        assert!(rendered.contains(endpoint));
    }
}
