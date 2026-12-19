use super::*;
use crate::operations::{Decision, Outcome};

#[test]
fn native_create_compatibility_gate_refuses_missing_leaf_and_nul() {
    let root = tempfile::tempdir().unwrap();
    let valid = Plan::create_file(root.path().join("empty"));
    for path in [PathBuf::new(), root.path().join("bad\0name")] {
        let invalid = Plan::create_file(path);
        let record =
            crate::operations::execute(&invalid, Default::default(), &false.into(), |_| {
                Decision::Skip
            });
        let [entry] = record.entries.as_slice() else {
            panic!("expected one failed native creation");
        };
        assert_eq!(entry.outcome, Outcome::Failed);
        assert!(entry.detail.contains("Enter one valid native file name"));
        assert!(root.path().read_dir().unwrap().next().is_none());
    }
    let record = crate::operations::execute(&valid, Default::default(), &false.into(), |_| {
        Decision::Skip
    });
    assert_eq!(record.entries[0].outcome, Outcome::Completed);
    assert_eq!(
        std::fs::metadata(valid.destination.unwrap()).unwrap().len(),
        0
    );
}

#[test]
fn editing_a_native_rename_target_clears_a_stale_directory_stamp() {
    let root = tempfile::tempdir().unwrap();
    let old = root.path().join("old");
    let next = root.path().join("next");
    std::fs::create_dir(&old).unwrap();
    std::fs::create_dir(&next).unwrap();
    let source = root.path().join("source");
    std::fs::write(&source, b"keep").unwrap();
    let mut app = crate::app::App::new(old.clone());
    let listing =
        crate::fs::list(&old, &crate::fs::IgnoreContext::isolated(), &false.into()).unwrap();
    assert!(app.complete_listing(0, 1, Ok(listing)));

    let error = Plan::paths(Operation::Rename, vec![source.clone()], None).unwrap_err();
    assert_eq!(error.to_string(), "An explicit destination is required");
    let mut plan = Plan::paths(
        Operation::Rename,
        vec![source.clone()],
        Some(old.join("renamed")),
    )
    .unwrap();
    plan.capture_destination(&app.panes[0]).unwrap();
    std::fs::rename(&old, root.path().join("old-replaced")).unwrap();
    std::fs::create_dir(&old).unwrap();
    assert!(plan.validate_directories().is_err());

    let target = next.join("renamed");
    plan.set_destination(target.clone());
    plan.validate_directories().unwrap();
    let (approved_source, approved_target) = plan.operation_paths(&plan.operands[0]).unwrap();
    assert_eq!(approved_source.as_local(), Some(source.as_path()));
    assert_eq!(
        approved_target
            .as_ref()
            .and_then(crate::operations::OperationPath::as_local),
        Some(target.as_path())
    );
    assert_eq!(std::fs::read(source).unwrap(), b"keep");
}
