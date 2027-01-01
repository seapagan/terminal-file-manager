use super::{App, Layout, Rect};

#[test]
fn mixed_backend_conflicts_show_the_remote_path_without_native_conversion() {
    use crate::operations::{Event, OperationPath, PendingConflict, SftpPath};
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("item");
    std::fs::write(&file, "owned").unwrap();
    let remote = crate::fs::Entry::from_sftp_metadata(
        b"/remote/item-\xff".as_slice().into(),
        b"item-\xff".as_slice().into(),
        russh_sftp::protocol::FileAttributes {
            permissions: Some(0o100644),
            ..Default::default()
        },
        0,
    );
    let target = SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse("other@server:2200").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([8; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        b"/remote/item-\xff",
    )
    .unwrap();
    let (reply, _receiver) = std::sync::mpsc::sync_channel(1);
    let mut app = App::new(root.path().into());
    app.operations.conflicts.push_back(PendingConflict {
        id: 1,
        choice: 0,
        all: false,
        reply,
        event: Event::Conflict {
            source: Box::new(crate::fs::inspect(&file)),
            destination: Box::new(remote),
            paths: Some(Box::new([file.clone().into(), OperationPath::Sftp(target)])),
            replace_available: true,
            newer_available: false,
        },
    });
    let area = Rect::new(0, 0, 160, 40);
    let layout = Layout::new(&app, area);
    assert!(layout.rows.iter().any(|row| {
        row.text
            .contains("sftp://other@server:2200/remote/item-%FF")
    }));
    let geometry = crate::ui::geometry(&app, area);
    assert!(geometry.operation_enabled(crossterm::event::KeyCode::Char('r')));
    assert!(!geometry.operation_enabled(crossterm::event::KeyCode::Char('n')));
}
