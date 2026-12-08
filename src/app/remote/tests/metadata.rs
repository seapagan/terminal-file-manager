use super::*;
use crate::ssh::SftpMetadata;

fn app() -> App {
    let mut app = App::new("/local".into());
    let attrs = FileAttributes {
        permissions: Some(0o120777),
        ..Default::default()
    };
    let entries = vec![
        entry(b"a-\xff", attrs.clone(), 0),
        entry(b"b-\xff", attrs, 1),
    ];
    app.install_remote_rows(0, REMOTE_PATH.into(), entries);
    app.panes[0].focus_row(1);
    app
}

fn inspected() -> SftpMetadata {
    SftpMetadata {
        attributes: FileAttributes {
            permissions: Some(0o120777),
            size: Some(8),
            ..Default::default()
        },
        link_target: Some(b"../leaf-\xff".as_slice().into()),
        canonical: Some(b"/below/leaf-\xff".as_slice().into()),
    }
}

#[test]
fn remote_metadata_preserves_raw_paths_and_rejects_obsolete_selection_results() {
    let mut app = app();
    let obsolete = app.request_metadata(0).unwrap();
    assert!(obsolete.native_path().is_none());
    assert!(app.request_metadata(0).is_none());
    app.panes[0].focus_row(2);
    let current = app.request_metadata(0).unwrap();
    assert!(!app.complete_remote_metadata(&obsolete, Ok(inspected())));
    assert!(app.complete_remote_metadata(&current, Ok(inspected())));
    let detail = &app.details[0];
    assert_eq!(
        detail.remote_link_target.as_ref().unwrap().as_bytes(),
        b"../leaf-\xff"
    );
    assert_eq!(
        detail.remote_canonical.as_ref().unwrap().as_bytes(),
        b"/below/leaf-\xff"
    );
    assert!(detail.entry.as_ref().unwrap().native_path().is_none());
}

#[test]
fn shared_metadata_views_render_remote_canonical_path_and_link_target() {
    let mut app = app();
    let request = app.request_metadata(0).unwrap();
    assert!(app.complete_remote_metadata(&request, Ok(inspected())));
    for popup in [false, true] {
        app.popup = popup;
        app.sidebar = !popup;
        app.panes[0].sidebar = !popup;
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        let theme = Theme::new(colored_text::ColorLevel::NoColor);
        terminal
            .draw(|frame| {
                ui::render(frame, &app, &theme);
            })
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        assert!(screen.contains("Canonical"));
        assert!(screen.contains("/below/leaf-�"));
        assert!(screen.contains("Link target"));
        assert!(screen.contains("../leaf-�"));
    }
}

#[test]
fn failed_remote_metadata_preserves_the_selected_listing_entry() {
    let mut app = app();
    let request = app.request_metadata(0).unwrap();
    let original = app.panes[0].current().unwrap().clone();
    assert!(app.complete_failure(&request, "Permission denied".into()));
    assert_eq!(app.panes[0].current(), Some(&original));
    let detail = &app.details[0];
    assert!(!detail.canonical_pending);
    assert_eq!(
        detail.entry.as_ref().unwrap().remote_path(),
        original.remote_path()
    );
    assert_eq!(
        detail.entry.as_ref().unwrap().error.as_deref(),
        Some("Permission denied")
    );
}
