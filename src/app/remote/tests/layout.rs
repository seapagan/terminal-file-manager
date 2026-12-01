use super::*;

const SCREEN: Rect = Rect::new(0, 0, 120, 26);

#[test]
fn connecting_and_disconnecting_preserve_the_active_pane_and_layout() {
    for (dual, maximized) in [(false, false), (true, false), (true, true)] {
        for active in [0, 1] {
            let mut app = App::new("/original".into());
            app.active = active;
            app.dual = dual;
            app.maximized = maximized;
            let original = ui::geometry(&app, SCREEN).panes;
            app.install_remote_rows(active, REMOTE_PATH.into(), Vec::new());
            assert_eq!(
                (app.dual, app.maximized, app.active),
                (dual, maximized, active)
            );
            assert_eq!(ui::geometry(&app, SCREEN).panes, original);
            assert!(app.panes[active].is_remote());
            app.leave_sftp(active).unwrap();
            assert_eq!(
                (app.dual, app.maximized, app.active),
                (dual, maximized, active)
            );
            assert_eq!(ui::geometry(&app, SCREEN).panes, original);
            assert_eq!(
                app.panes[active].local_path(),
                &std::path::PathBuf::from("/original")
            );
        }
    }
}

#[test]
fn opening_the_second_pane_after_ssh_keeps_the_original_starting_directory() {
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("visited");
    std::fs::create_dir(&child).unwrap();
    let mut app = local_app(root.path());
    let navigation = app.request_listing(0, child.clone());
    let listing = fs::list(&child, &IgnoreContext::isolated(), &false.into()).unwrap();
    assert!(app.complete_listing(0, navigation.generation, Ok(listing)));

    app.install_remote_rows(0, REMOTE_PATH.into(), Vec::new());
    assert!(ui::geometry(&app, SCREEN).panes[1].is_none());
    let mut input = controller(app);
    let geometry = ui::geometry(&input.app, SCREEN);
    input.dispatch(Action::TogglePanes, &geometry);

    assert!(ui::geometry(&input.app, SCREEN).panes[1].is_some());
    assert_eq!(input.app.panes[1].local_path(), root.path());
    input.app.leave_sftp(0).unwrap();
    assert_eq!(input.app.panes[0].local_path(), &child);
    assert!(input.app.dual);
}
