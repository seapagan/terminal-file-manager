use super::*;
use crate::{
    operations::{SftpPath, TrashResult, trash::Receipt},
    ssh::{Authentication, FilesystemIdentity, endpoint::Endpoint},
};

#[test]
fn ssh_trash_evidence_shows_both_exact_recovery_locations() {
    let endpoint = Endpoint::parse("user@fixture").unwrap();
    let identity = FilesystemIdentity {
        host_key: russh::keys::ssh_key::Fingerprint::Sha256([7; 32]),
        authentication: Authentication::Password,
    };
    let path = |name: &[u8]| SftpPath::new(endpoint.clone(), identity.clone(), name).unwrap();
    let rows = trash_evidence(&TrashResult {
        receipt: Receipt::Sftp {
            path: path(b"/trash/files/report-\xff"),
            info: path(b"/trash/info/report-\xff.trashinfo"),
        },
        validated_files: 3,
        validated_directories: 2,
    });
    assert_eq!(
        rows[2].text.trim(),
        "SSH Trash target: sftp://user@fixture:22/trash/files/report-%FF"
    );
    assert_eq!(
        rows[3].text.trim(),
        "Recovery metadata: sftp://user@fixture:22/trash/info/report-%FF.trashinfo"
    );
    assert!(rows[1].text.contains("3 files, 2 directories"));
}
