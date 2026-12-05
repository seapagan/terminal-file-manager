use super::*;

#[test]
fn recovery_preserves_pane_state_and_rejects_a_result_from_the_lost_connection() {
    let mut app = remote_app();
    let child_path = b"/name-\xff".as_slice();
    let child = app.request_remote_entry(1, child_path.into()).unwrap();
    assert!(
        app.complete_sftp(
            &child,
            Ok([b"keep-a".as_slice(), b"keep-b", b"hidden"]
                .into_iter()
                .enumerate()
                .map(|(order, name)| entry(name, FileAttributes::default(), order))
                .collect())
        )
    );
    app.panes[1].set_filter("keep".into());
    app.panes[1].move_cursor(1, 12);
    app.panes[1].toggle_mark();
    app.panes[1].move_cursor(1, 12);
    let obsolete = app.remote_refresh(1).unwrap();
    app.ssh_unavailable(1, Link::Reconnecting);
    assert!(!app.complete_sftp(&obsolete, Ok(vec![])));
    assert!(app.request_sftp_ignore(1).is_none());
    assert!(app.remote_history(false).is_none());
    assert_retained(&app, child_path);
    app.ssh_unavailable(1, Link::Disconnected);
    assert!(app.panes[1].ssh_link() == Some(Link::Disconnected));
    assert_retained(&app, child_path);

    let refresh = app.refresh_recovered_ssh(1).unwrap();
    assert_eq!(refresh.kind.sftp_path().unwrap().as_bytes(), child_path);
    assert!(app.complete_sftp(&refresh, Err("No such file".into())));
    assert_eq!(app.panes[1].ssh_link().unwrap().suffix(), " [stale]");
    assert_retained(&app, child_path);

    let back = app.remote_history(false).unwrap();
    assert!(app.complete_sftp(&back, Ok(vec![directory()])));
    assert_eq!(app.panes[1].ssh_link().unwrap().suffix(), "");
}

fn assert_retained(app: &App, child_path: &[u8]) {
    let pane = &app.panes[1];
    assert_eq!(pane.remote_path(), Some(child_path));
    assert_eq!(pane.entries.len(), 3);
    assert_eq!(pane.visible.len(), 2);
    assert_eq!(pane.filter, "keep");
    assert_eq!(
        pane.current().unwrap().remote_name(),
        Some(b"keep-b".as_slice())
    );
    assert_eq!(
        pane.remote_marks,
        HashSet::from([SftpString::from(b"/remote-\xff/keep-a".as_slice())])
    );
}
