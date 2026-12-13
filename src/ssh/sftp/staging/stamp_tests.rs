use super::*;

fn regular_stage() -> FileAttributes {
    FileAttributes {
        permissions: Some(0o100600),
        size: Some(17),
        mtime: Some(7),
        uid: Some(11),
        gid: Some(13),
        ..Default::default()
    }
}

#[test]
fn accepts_different_permission_views_only_across_close() {
    let path = regular_stage();
    let handle = FileAttributes {
        permissions: Some(0o100666),
        ..path.clone()
    };
    assert!(same_stage_stamp(&handle, &path));
    assert!(!same_stage(&path, &handle));
}

#[test]
fn rejects_changed_stage_evidence_across_close() {
    let path = regular_stage();
    let changes = [
        FileAttributes {
            permissions: Some(0o120600),
            ..path.clone()
        },
        FileAttributes {
            permissions: None,
            ..path.clone()
        },
        FileAttributes {
            size: Some(16),
            ..path.clone()
        },
        FileAttributes {
            size: None,
            ..path.clone()
        },
        FileAttributes {
            mtime: Some(8),
            ..path.clone()
        },
        FileAttributes {
            uid: Some(12),
            ..path.clone()
        },
        FileAttributes {
            gid: Some(14),
            ..path.clone()
        },
    ];
    for handle in changes {
        assert!(!same_stage_stamp(&handle, &path), "{handle:?}");
    }
}
