use super::*;
use crate::operations::execute::sftp::payload::tests::*;
use std::{cell::RefCell, sync::atomic::Ordering};

mod recovery;

struct Fixture {
    _root: tempfile::TempDir,
    path: std::path::PathBuf,
    expected: FileAttributes,
    target: Option<SftpString>,
    wire: Wire,
    result: EntryResult,
}

impl Fixture {
    fn new(kind: EntryKind, expected: FileAttributes) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("download");
        Self {
            _root: root,
            result: result(&path, false, kind),
            path,
            expected,
            target: (kind == EntryKind::Link).then(|| b"target".as_slice().into()),
            wire: Wire::default(),
        }
    }

    fn regular(data: Vec<u8>) -> Self {
        let mut fixture = Self::new(EntryKind::File, regular(data.len()));
        fixture.wire.stats = [Ok(fixture.expected.clone()), Ok(fixture.expected.clone())].into();
        fixture.wire.download = Some((data, Ok(())));
        fixture
    }

    async fn run(
        &mut self,
        job: &mut Job<impl FnMut(Event) -> Decision>,
        previous: Option<&Entry>,
    ) -> safety::Result<Entry> {
        download_leaf(
            job,
            &mut self.wire,
            &remote(REMOTE),
            (&self.expected, self.target.as_ref()),
            &self.path,
            previous,
            &mut self.result,
        )
        .await
    }

    fn assert_directory(&self, entries: usize) {
        let contents = std::fs::read_dir(self._root.path()).unwrap();
        assert_eq!(contents.count(), entries);
    }

    #[cfg(unix)]
    fn use_distinct_source_mode(&mut self) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;

        let reference = self.path.with_file_name("ordinary-file");
        let mode = File::create(&reference)
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        std::fs::remove_file(reference).unwrap();
        self.expected.permissions = Some(if mode == 0o600 { 0o100640 } else { 0o100600 });
        self.wire.stats = [Ok(self.expected.clone()), Ok(self.expected.clone())].into();
        mode
    }
}

#[tokio::test]
async fn download_streams_verifies_metadata_and_publishes_regular_replacement() {
    let bytes = payload();
    let mut fixture = Fixture::regular(bytes.clone());
    #[cfg(unix)]
    let default_mode = fixture.use_distinct_source_mode();
    std::fs::write(&fixture.path, b"old").unwrap();
    let previous = fs::inspect(&fixture.path);
    let path = fixture.path.clone();
    let route = (
        fixture.result.source.clone(),
        fixture.result.destination.clone().unwrap(),
    );
    let mut progress = Vec::new();
    let mut job = Job::new(true, |event| {
        match event {
            Event::OwnedStage { root, payload } => assert_replacement_stage(&root, &payload, &path),
            event => record_progress(event, &route, &mut progress),
        }
        Decision::Replace
    });
    let committed = fixture.run(&mut job, Some(&previous)).await.unwrap();
    assert_eq!(fixture.wire.parent_checks, 1);
    let size = bytes.len() as u64;
    assert_native_metadata(&committed, size);
    #[cfg(unix)]
    assert_eq!(committed.mode.unwrap() & 0o777, default_mode);
    assert_eq!(std::fs::read(&fixture.path).unwrap(), bytes);
    assert!(fixture.result.detail.is_empty());
    assert!(fixture.result.checksum_verified);
    assert_eq!(fixture.result.bytes, size);
    assert!(fixture.result.recovery.is_none());
    fixture.assert_directory(1);
    super::super::tests::assert_transfer_progress(&progress, size);
}

fn assert_replacement_stage(root: &Entry, payload: &Entry, destination: &Path) {
    assert_eq!(payload.kind, EntryKind::File);
    assert_eq!(
        payload.local_path().parent(),
        Some(root.local_path().as_path())
    );
    assert_eq!(root.local_path().parent(), destination.parent());
    #[cfg(unix)]
    assert_eq!(root.mode.unwrap() & 0o077, 0);
    assert_eq!(std::fs::read(destination).unwrap(), b"old");
}

fn assert_native_metadata(committed: &Entry, size: u64) {
    assert_eq!(committed.size, Some(size));
    assert_eq!(committed.modified, Some(native_time(MTIME)));
    assert_eq!(committed.accessed, Some(native_time(MTIME + 2)));
}

#[cfg(windows)]
#[tokio::test]
async fn download_inherits_direct_child_acl() {
    use std::process::Command;

    let mut fixture = Fixture::regular(b"data".to_vec());
    let parent = fixture._root.path();
    let setup = Command::new("icacls.exe")
        .arg(parent)
        .args(["/grant", "*S-1-1-0:(OI)(IO)(NP)R"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let ordinary = parent.join("ordinary");
    let intermediate = parent.join("intermediate");
    std::fs::create_dir(&intermediate).unwrap();
    let nested = intermediate.join("nested");
    std::fs::write(&ordinary, b"").unwrap();
    std::fs::write(&nested, b"").unwrap();

    fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap();
    let acl = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "
            $ErrorActionPreference = 'Stop'
            foreach ($path in @($env:TFM_DOWNLOAD_DIRECT, $env:TFM_DOWNLOAD_NESTED, $env:TFM_DOWNLOAD_RESULT)) {
                (Get-Acl -LiteralPath $path).GetSecurityDescriptorSddlForm('Access')
            }
        "])
        .env("TFM_DOWNLOAD_DIRECT", ordinary)
        .env("TFM_DOWNLOAD_NESTED", nested)
        .env("TFM_DOWNLOAD_RESULT", &fixture.path)
        .output()
        .unwrap();
    assert!(acl.status.success(), "{acl:?}");
    let sddl = String::from_utf8(acl.stdout).unwrap();
    let descriptors: Vec<_> = sddl.lines().collect();
    assert_eq!(descriptors.len(), 3, "{sddl}");
    assert_ne!(
        descriptors[0], descriptors[1],
        "fixture ACL must distinguish each generation"
    );
    assert_eq!(descriptors[0], descriptors[2], "{sddl}");
}

#[tokio::test]
async fn download_missing_metadata_is_reported_without_checksum_or_replacement() {
    let mut fixture = Fixture::regular(b"data".to_vec());
    fixture.expected.atime = None;
    fixture.expected.mtime = None;
    fixture.wire.stats = [Ok(fixture.expected.clone()), Ok(fixture.expected.clone())].into();
    fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap();
    assert!(
        fixture
            .result
            .detail
            .contains("omitted one or more file timestamps")
    );
    assert!(!fixture.result.checksum_verified);
    assert_eq!(std::fs::read(&fixture.path).unwrap(), b"data");
    fixture.assert_directory(1);
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires the writable native SSH fixture on APFS"]
async fn download_inherits_direct_child_macos_acl() {
    use std::process::Command;

    let mut fixture = Fixture::regular(b"data".to_vec());
    let parent = fixture._root.path();
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "group:everyone allow read,file_inherit,only_inherit"])
            .arg(parent)
            .status()
            .unwrap()
            .success()
    );
    let ordinary = parent.join("ordinary");
    let intermediate = parent.join("intermediate");
    std::fs::create_dir(&intermediate).unwrap();
    let nested = intermediate.join("nested");
    std::fs::write(&ordinary, b"").unwrap();
    std::fs::write(&nested, b"").unwrap();
    fixture
        .run(&mut Job::new(false, |_| Decision::Replace), None)
        .await
        .unwrap();

    let acl = |path: &std::path::Path| {
        let result = Command::new("/bin/ls")
            .args(["-led"])
            .arg(path)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_ne!(
        acl(&ordinary),
        acl(&nested),
        "fixture ACL must distinguish generations"
    );
    assert_eq!(acl(&ordinary), acl(&fixture.path));
}

#[tokio::test]
async fn download_partial_stream_and_size_mismatch_clean_up_without_replacing() {
    for transport_error in [true, false] {
        let mut fixture = Fixture::regular(b"full contents".to_vec());
        let transfer = if transport_error {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        };
        fixture.wire.download = Some((b"partial".to_vec(), transfer));
        std::fs::write(&fixture.path, b"sentinel").unwrap();
        let previous = fs::inspect(&fixture.path);
        let mut job = Job::new(true, |event| {
            assert!(matches!(
                event,
                Event::OwnedStage { .. }
                    | Event::Progress {
                        stage: Stage::Transferring | Stage::Verifying,
                        ..
                    }
            ));
            Decision::Replace
        });
        let error = fixture.run(&mut job, Some(&previous)).await.unwrap_err();
        if transport_error {
            assert_eq!(error.outcome, Outcome::Failed);
            assert_eq!(job.errors, [io::ErrorKind::BrokenPipe]);
        } else {
            assert_eq!(error.outcome, Outcome::Changed);
            assert!(error.detail.contains("size differs"));
        }
        assert_eq!(fixture.result.bytes, 7);
        assert!(!fixture.result.checksum_verified);
        assert!(fixture.result.recovery.is_none());
        assert_eq!(std::fs::read(&fixture.path).unwrap(), b"sentinel");
        fixture.assert_directory(1);
    }
}

#[tokio::test]
async fn download_independent_checksum_rejects_same_length_stage_corruption() {
    let mut fixture = Fixture::regular(b"good".to_vec());
    let mut stage_path = None;
    let mut job = Job::new(true, |event| {
        match event {
            Event::OwnedStage { payload, .. } => stage_path = payload.path.clone(),
            Event::Progress {
                stage: Stage::Transferring,
                ..
            } => {
                std::fs::write(stage_path.as_ref().unwrap(), b"evil").unwrap();
            }
            Event::Progress {
                stage: Stage::Verifying,
                ..
            } => {}
            _ => panic!("unverified stage advanced"),
        }
        Decision::Replace
    });
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::Changed);
    assert!(error.detail.contains("SHA-256 differs"));
    assert!(!fixture.result.checksum_verified);
    fixture.assert_directory(0);
}

#[tokio::test]
async fn download_source_change_or_disappearance_after_verification_prevents_commit() {
    for observation in [Ok(regular(99)), Err(io::ErrorKind::NotFound.into())] {
        let mut fixture = Fixture::regular(b"contents".to_vec());
        fixture.wire.stats[1] = observation;
        let mut stages = Vec::new();
        let mut job = Job::new(false, |event| {
            if let Event::Progress { stage, .. } = event {
                stages.push(stage);
            }
            Decision::Replace
        });
        let error = fixture.run(&mut job, None).await.unwrap_err();
        assert_eq!(error.outcome, Outcome::Changed);
        assert_eq!(fixture.wire.parent_checks, 1);
        assert_eq!(
            stages,
            [Stage::Transferring, Stage::Verifying, Stage::Verified]
        );
        fixture.assert_directory(0);
    }
}

#[tokio::test]
async fn download_late_collision_preserves_new_occupant() {
    let mut fixture = Fixture::regular(b"contents".to_vec());
    let path = fixture.path.clone();
    let mut job = Job::new(false, |event| {
        if matches!(
            event,
            Event::Progress {
                stage: Stage::Verified,
                ..
            }
        ) {
            std::fs::write(&path, b"late occupant").unwrap();
        }
        Decision::Replace
    });
    assert_eq!(
        fixture.run(&mut job, None).await.unwrap_err().outcome,
        Outcome::Changed
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"late occupant");
    fixture.assert_directory(1);
}

#[tokio::test]
async fn download_refused_claim_stops_before_remote_io() {
    let mut fixture = Fixture::regular(b"contents".to_vec());
    let mut job = Job::new(false, |event| {
        assert!(matches!(event, Event::OwnedStage { .. }));
        Decision::Cancel
    });
    assert_eq!(
        fixture.run(&mut job, None).await.unwrap_err().outcome,
        Outcome::Changed
    );
    assert_eq!(fixture.wire.parent_checks, 0);
    assert!(fixture.wire.download.is_some());
    assert_eq!(fixture.result.bytes, 0);
    fixture.assert_directory(0);
}

#[tokio::test]
async fn download_cancellation_during_stream_stops_writes_and_removes_stage() {
    let mut fixture = Fixture::regular(payload());
    let cancel = std::rc::Rc::new(AtomicBool::new(false));
    let mut job = Job::new(true, |event| {
        if matches!(
            event,
            Event::Progress {
                stage: Stage::Transferring,
                ..
            }
        ) {
            cancel.store(true, Ordering::Relaxed);
        }
        Decision::Replace
    });
    job.cancel = cancel.clone();
    assert_eq!(
        fixture.run(&mut job, None).await.unwrap_err().outcome,
        Outcome::Cancelled
    );
    assert_eq!(fixture.result.bytes, CHUNK as u64);
    assert!(!fixture.result.checksum_verified);
    fixture.assert_directory(0);
}

#[tokio::test]
async fn download_post_commit_cleanup_failure_retains_publication_evidence() {
    let mut fixture = Fixture::regular(b"contents".to_vec());
    let root_path = RefCell::new(None);
    let mut job = Job::new(false, |event| {
        if let Event::OwnedStage { root, .. } = event {
            let path = root.local_path();
            std::fs::write(path.join("unexpected"), b"occupant").unwrap();
            root_path.replace(Some(path.clone()));
        }
        Decision::Replace
    });
    let error = fixture.run(&mut job, None).await.unwrap_err();
    assert_eq!(error.outcome, Outcome::OutcomeUnknown);
    let Some(Recovery::Native(evidence)) = fixture.result.recovery.as_ref() else {
        panic!("native destination publication requires native recovery");
    };
    let root = root_path.into_inner().unwrap();
    assert_eq!(evidence.staging_path(), Some(root.as_path()));
    assert!(evidence.source.is_none());
    assert_eq!(evidence.destination.as_ref(), Some(&fixture.path));
    assert!(evidence.committed.is_some());
    assert!(!fixture.result.recovery.as_ref().unwrap().allows_sftp_exit());
    assert!(fixture.result.destination_committed);
    assert_eq!(fixture.result.source, OperationPath::Sftp(remote(REMOTE)));
    assert_eq!(std::fs::read(root.join("unexpected")).unwrap(), b"occupant");
    assert_eq!(std::fs::read(&fixture.path).unwrap(), b"contents");
}

fn link_attrs() -> FileAttributes {
    FileAttributes {
        permissions: Some(0o120777),
        ..FileAttributes::default()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn download_broken_raw_link_is_published_only_if_target_still_matches() {
    use std::os::unix::ffi::OsStrExt;

    let raw = &b"missing-\xff"[..];
    for changed in [false, true] {
        let mut fixture = Fixture::new(EntryKind::Link, link_attrs());
        fixture.wire.stats = [Ok(fixture.expected.clone()), Ok(fixture.expected.clone())].into();
        let current = if changed { &b"changed"[..] } else { raw };
        fixture.target = Some(raw.into());
        fixture.wire.links = [Ok(raw.into()), Ok(current.into())].into();
        let mut stages = Vec::new();
        let mut job = Job::new(false, |event| {
            if let Event::Progress { stage, bytes, .. } = event {
                assert_eq!(bytes, 0);
                stages.push(stage);
            }
            Decision::Replace
        });
        let result = fixture.run(&mut job, None).await;
        assert_eq!(fixture.wire.parent_checks, 1);
        if changed {
            let error = result.unwrap_err();
            assert_eq!(error.outcome, Outcome::Changed);
            assert!(error.detail.contains("target changed"));
            assert_eq!(stages, [Stage::Verified]);
            fixture.assert_directory(0);
        } else {
            assert_eq!(result.unwrap().kind, EntryKind::Link);
            assert_eq!(
                std::fs::read_link(&fixture.path)
                    .unwrap()
                    .as_os_str()
                    .as_bytes(),
                raw
            );
            assert_eq!(
                stages,
                [Stage::Verified, Stage::Publishing, Stage::Committed]
            );
            fixture.assert_directory(1);
        }
    }
}

#[tokio::test]
async fn download_refuses_unsupported_source_before_creating_stage() {
    for (attrs, checksum, detail) in [
        (link_attrs(), true, "SHA-256 verification is unavailable"),
        (
            FileAttributes {
                size: None,
                ..regular(0)
            },
            false,
            "source size was unavailable",
        ),
        (
            FileAttributes {
                permissions: Some(0o040755),
                ..FileAttributes::default()
            },
            false,
            "not a verified regular file",
        ),
    ] {
        let mut fixture = Fixture::new(EntryKind::File, attrs);
        let mut job = Job::new(checksum, |_| panic!("unexpected event"));
        let error = fixture.run(&mut job, None).await.unwrap_err();
        assert_eq!(error.outcome, Outcome::Failed);
        assert!(error.detail.contains(detail));
        assert_eq!(fixture.wire.parent_checks, 0);
        fixture.assert_directory(0);
    }
}

#[cfg(not(unix))]
#[tokio::test]
async fn download_rejects_links_without_native_type_evidence() {
    let mut fixture = Fixture::new(EntryKind::Link, link_attrs());
    let error = fixture
        .run(&mut Job::new(false, |_| panic!("unexpected event")), None)
        .await
        .unwrap_err();
    assert_eq!(error.outcome, Outcome::Failed);
    assert!(error.detail.contains("native Windows link type"));
    fixture.assert_directory(0);
}
