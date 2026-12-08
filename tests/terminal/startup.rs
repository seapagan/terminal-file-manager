//! Startup persistence and real terminal compatibility review.
use super::*;

#[test]
fn startup_parent_focus_is_immediately_actionable_in_a_real_terminal() {
    let storage = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir_in(storage.path()).unwrap();
    let child = root.path().join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("inside-ready"), "owned").unwrap();
    fs::write(root.path().join("parent-ready"), "owned").unwrap();
    for path in [child.as_path(), child.strip_prefix(storage.path()).unwrap()] {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
        command.arg(path);
        command.cwd(storage.path());
        isolate(&mut command, storage.path());
        drive(
            command,
            &[
                ("inside-ready", "\r"),
                ("parent-ready", "\r"),
                ("inside-ready", "\u{1b}p"),
                ("Two-pane layout", "\t\u{1b}p"),
                ("Single-pane layout", "\r"),
                ("parent-ready", "q"),
            ],
            false,
        );
    }
}

#[test]
fn both_panes_start_on_parent_with_relative_and_mixed_paths() {
    let storage = tempfile::tempdir().unwrap();
    let left = storage.path().join("first/left");
    let right = storage.path().join("second/right");
    for (path, side) in [(&left, "left"), (&right, "right")] {
        fs::create_dir_all(path).unwrap();
        fs::write(path.join(format!("{side}-startup")), "owned").unwrap();
        fs::write(
            path.parent().unwrap().join(format!("{side}-parent-ok")),
            "owned",
        )
        .unwrap();
    }
    let rel_left = left.strip_prefix(storage.path()).unwrap();
    let rel_right = right.strip_prefix(storage.path()).unwrap();
    for (left, right) in [
        (rel_left, rel_right),
        (left.as_path(), rel_right),
        (rel_left, right.as_path()),
    ] {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
        command.arg(left);
        command.arg(right);
        command.cwd(storage.path());
        isolate(&mut command, storage.path());
        drive(
            command,
            &[
                ("left-startup", "\r"),
                ("left-parent-ok", "\t\r"),
                ("right-parent-ok", "\r"),
                ("right-startup", "q"),
            ],
            false,
        );
    }
}

#[test]
fn fresh_script_matches_wrapped_cells_at_the_resized_session_width() {
    use std::{
        io::Write,
        time::{Duration, Instant},
    };

    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("resize-ready"), "owned").unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
    command.cwd(root.path());
    isolate(&mut command, root.path());
    let mut session = terminal_driver::Session::open(command).unwrap();
    let mut script = session.script();
    let mut transcript = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while script.step == 0 {
        assert!(Instant::now() < deadline, "initial listing timed out");
        session
            .read_step(
                Duration::from_millis(20),
                &mut script,
                &[("resize-ready", "")],
                &mut transcript,
                true,
            )
            .unwrap();
    }

    let mut keys = Vec::new();
    // At 65 columns, the trailing a wraps to row 2 and X overwrites it.
    session
        .script()
        .observe(b"\x1b[1;65Hba\x1b[2;1HX", &[("bX", "q")], &mut keys)
        .unwrap();
    assert_eq!(keys, b"q");
    session.writer.as_mut().unwrap().write_all(&keys).unwrap();
    session
        .drive(&[], deadline, &mut transcript, false)
        .unwrap();
}

#[test]
fn browser_starts_at_cwd_and_explicit_path_and_restores_terminal() {
    let storage = tempfile::tempdir().unwrap();
    let working = storage.path().join("working");
    let target = storage.path().join("target");
    fs::create_dir(&working).unwrap();
    fs::create_dir(&target).unwrap();
    for (root, sentinel, peer) in [
        (&working, "working-sentinel", "working-peer"),
        (&target, "target-sentinel", "target-peer"),
    ] {
        fs::write(root.join(sentinel), "read only").unwrap();
        fs::create_dir(root.join("peer-check")).unwrap();
        fs::write(root.join("peer-check").join(peer), "read only").unwrap();
    }
    for (explicit, expected, other, peer) in [
        (false, "working-sentinel", "target-sentinel", "working-peer"),
        (true, "target-sentinel", "working-sentinel", "target-peer"),
    ] {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
        if explicit {
            command.arg(&target);
        }
        command.cwd(&working);
        isolate(&mut command, storage.path());
        let output = drive(
            command,
            &[
                (expected, "\x1b[B\x1b[B\r"),
                ("The file viewer is not available yet.", "\u{1b}p"),
                ("┐┌", "\t\x1b[B\r"),
                (peer, "q"),
            ],
            true,
        );
        assert!(output.contains(expected));
        assert!(!output.contains(other));
        assert_eq!(
            fs::read(if explicit { &target } else { &working }.join(expected)).unwrap(),
            b"read only"
        );
        assert_checked(storage.path());
    }
}

#[test]
fn diagnostics_uses_startup_capability_in_a_controlled_real_terminal() {
    let storage = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir_in(storage.path()).unwrap();
    fs::write(root.path().join("diagnostics-sentinel"), "read only").unwrap();
    for (forced, expected, vte) in [
        (None, "TrueColor", None),
        (Some("0"), "NoColor", Some("8400")),
        (Some("1"), "Ansi16", Some("")),
        (Some("2"), "Ansi256", Some("bad")),
        (Some("3"), "TrueColor", Some("8400")),
    ] {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
        command.cwd(root.path());
        isolate(&mut command, storage.path());
        // Only this child drops inherited overrides; precedence tests stay intact.
        for name in ["NO_COLOR", "FORCE_COLOR", "CLICOLOR", "CLICOLOR_FORCE"] {
            command.env_remove(name);
        }
        command.env("COLORTERM", "truecolor");
        if let Some(value) = vte {
            command.env("VTE_VERSION", value);
        }
        if let Some(value) = forced {
            command.env("FORCE_COLOR", value);
        }
        let scroll = "\u{1b}[6;3~".repeat(200);
        let output = drive(
            command,
            &[
                ("diagnostics-sentinel", "\u{1b}[24~"),
                (&format!("Applied ColorLevel: {expected}"), &scroll),
                // Exact values are checked in the diagnostics buffer tests;
                // differential output may reuse <unset> from the previous row.
                ("VTE_VERSION", "\u{1b}[24~\u{1b}[F\r"),
                ("The file viewer is not available yet.", "q"),
            ],
            true,
        );
        assert!(output.contains("Startup stdout TTY"));
        assert!(output.contains("xterm-256color"));
    }
    assert_eq!(
        fs::read(root.path().join("diagnostics-sentinel")).unwrap(),
        b"read only"
    );
    assert_checked(storage.path());
}

#[test]
fn startup_compound_review_saves_choices_and_stays_suppressed() {
    use terminal_file_manager::settings::Store;
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("review-ready"), "owned").unwrap();
    let config = root.path().join("config/tfm/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "mouse = false\nsidebar_left = true\ncompound_extensions = ['.tar.gz']\ncompound_extensions_extend = ['.tar.gz', '.user.js']").unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
    command.cwd(root.path());
    isolate(&mut command, root.path());
    drive(
        command,
        &[
            ("Compound extension compatibility", "d"),
            ("Review custom extensions", "r"),
            ("review-ready", "q"),
        ],
        true,
    );
    let saved = Store::load(config.clone()).unwrap().settings;
    assert!(saved.compound_extensions.is_none());
    assert_eq!(saved.compound_extensions_extend, [".user.js"]);
    assert!(saved.sidebar_left && !saved.mouse);
    assert_eq!(
        saved.compound_extensions_checked_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
    command.cwd(root.path());
    isolate(&mut command, root.path());
    let output = drive(command, &[("review-ready", "q")], true);
    assert!(!output.contains("Compound extension compatibility"));
    assert!(
        Store::load(config)
            .unwrap()
            .settings
            .compound_extensions
            .is_none()
    );
}

fn assert_checked(root: &std::path::Path) {
    let store =
        terminal_file_manager::settings::Store::load(root.join("config/tfm/config.toml")).unwrap();
    assert_eq!(
        store
            .settings
            .compound_extensions_checked_version
            .as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn configuration_save_errors_allow_startup_interactive_browsing_and_normal_quit() {
    for checked in [false, true] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("save-error-ready"), "owned").unwrap();
        let path = root.path().join("config/tfm/config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let target = root.path().join("original.toml");
        let mut text = "mouse = false\n".to_owned();
        if checked {
            text.push_str(&format!(
                "compound_extensions_checked_version = '{}'\n",
                env!("CARGO_PKG_VERSION")
            ));
        }
        fs::write(&target, &text).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &path).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&target, &path).unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tfm"));
        command.cwd(root.path());
        isolate(&mut command, root.path());
        let mut steps = Vec::new();
        if checked {
            steps.push(("save-error-ready", "h"));
        }
        steps.extend([
            ("Could not save configuration", "?"),
            ("Help", "\u{1b}"),
            ("save-error-ready", "q"),
        ]);
        drive(command, &steps, false);
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
        assert!(fs::symlink_metadata(path).unwrap().is_symlink());
    }
}
