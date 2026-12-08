use super::*;

#[test]
fn remote_probe_requires_a_complete_frame_and_an_absolute_executable() {
    for invalid in [
        b"login text without any frame".as_slice(),
        b"tfm-capabilities-v2\0zoxide-runs\0\0tfm-end\0",
        b"tfm-capabilities-v2\0zoxide-runs\0bin/zoxide\0tfm-end\0",
        b"tfm-capabilities-v2\0zoxide-runs\0/\0tfm-end\0",
        b"tfm-capabilities-v2\0zoxide-runs\0/usr/bin/zoxide\0tfm-end",
        b"tfm-capabilities-v2\0unknown-status\0tfm-end\0",
    ] {
        assert_eq!(parse(invalid), None, "{invalid:?}");
    }
}

#[test]
fn remote_probe_retains_raw_path_bytes() {
    let tools = parse(
        b"banner\ntfm-capabilities-v2\0zoxide-runs\0/home/user/cargo '\n\xff/bin/zoxide\0tfm-end\0",
    )
    .unwrap();
    assert_eq!(
        tools.zoxide,
        Zoxide::Runs(Arc::from(b"/home/user/cargo '\n\xff/bin/zoxide".as_slice()))
    );
}

#[cfg(unix)]
mod shell {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::{Path, PathBuf},
        process::Command,
    };

    const VERSION: &[u8] = b"#!/bin/sh\n[ \"$#\" -eq 1 ] && [ \"$1\" = --version ]\n";

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn path(&self, name: impl AsRef<Path>) -> PathBuf {
            self.0.path().join(name)
        }

        fn tool(&self, name: impl AsRef<Path>, program: &[u8]) -> PathBuf {
            let path = self.path(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, program).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }

        fn probe(&self, path: &str, cargo_home: Option<&Path>) -> Tools {
            self.probe_at_home(path, &self.path("home"), cargo_home)
        }

        fn probe_at_home(&self, path: &str, home: &Path, cargo_home: Option<&Path>) -> Tools {
            let mut probe = Command::new("/bin/sh");
            probe
                .args(["-c", COMMAND])
                .current_dir(self.0.path())
                .env_clear()
                .env("HOME", home)
                .env("PATH", path);
            if let Some(cargo_home) = cargo_home {
                probe.env("CARGO_HOME", cargo_home);
            }
            let output = probe.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(output.stdout.len() + output.stderr.len() <= OUTPUT_LIMIT);
            parse(&output.stdout).unwrap()
        }
    }

    fn runs(path: &Path) -> Zoxide {
        Zoxide::Runs(Arc::from(path.as_os_str().as_encoded_bytes()))
    }

    #[test]
    fn path_precedes_the_fallbacks_and_all_tools_use_the_same_search() {
        let fixture = Fixture::new();
        fixture.tool("real bin/zoxide", VERSION);
        symlink(fixture.path("real bin"), fixture.path("bin with spaces")).unwrap();
        let preferred = fixture.path("bin with spaces/zoxide");
        fixture.tool("home/.local/bin/zoxide", b"#!/bin/sh\nexit 1\n");
        fs::create_dir(fixture.path("bin with spaces/trash-put")).unwrap();
        fixture.tool("home/.local/bin/trash-put", VERSION);
        fixture.tool("home/.cargo/bin/gio", VERSION);

        let path = format!("empty:{}", fixture.path("bin with spaces").display());
        let tools = fixture.probe(&path, None);
        assert_eq!(tools.zoxide, runs(&preferred));
        assert!(tools.trash_put && tools.gio);
    }

    #[test]
    fn local_bin_precedes_cargo_and_empty_cargo_home_uses_the_default() {
        let fixture = Fixture::new();
        let local = fixture.tool("home/.local/bin/zoxide", VERSION);
        let cargo = fixture.tool("home/.cargo/bin/zoxide", VERSION);

        assert_eq!(fixture.probe("empty", None).zoxide, runs(&local));
        fs::remove_file(local).unwrap();
        assert_eq!(
            fixture.probe("empty", Some(Path::new(""))).zoxide,
            runs(&cargo)
        );
    }

    #[test]
    fn custom_cargo_path_preserves_shell_metacharacters() {
        let fixture = Fixture::new();
        let cargo = fixture.path("cargo: path '\n$(touch probe-ran)");
        let zoxide = fixture.tool(cargo.join("bin/zoxide"), VERSION);
        fixture.tool(cargo.join("bin/trash-put"), VERSION);
        fixture.tool("home/.cargo/bin/gio", VERSION);

        let tools = fixture.probe("empty", Some(&cargo));
        assert_eq!(tools.zoxide, runs(&zoxide));
        assert!(tools.trash_put);
        assert!(!tools.gio);
        assert!(!fixture.path("probe-ran").exists());
    }

    #[test]
    fn skips_empty_and_relative_path_entries_before_an_absolute_match() {
        let fixture = Fixture::new();
        let trap = b"#!/bin/sh\n: > probe-ran\n";
        fixture.tool("zoxide", trap);
        fixture.tool("relative/zoxide", trap);
        fixture.tool("relative/trash-put", trap);
        let tool = fixture.tool("absolute/zoxide", VERSION);
        let path = format!(":relative:{}", fixture.path("absolute").display());
        let tools = fixture.probe(&path, None);
        assert_eq!(tools.zoxide, runs(&tool));
        assert!(!tools.trash_put);
        assert!(!fixture.path("probe-ran").exists());
    }

    #[test]
    fn skips_relative_home_and_cargo_directories() {
        let fixture = Fixture::new();
        let trap = b"#!/bin/sh\n: > probe-ran\n";
        for path in [
            "relative/.local/bin/zoxide",
            "relative/.cargo/bin/zoxide",
            "cargo/bin/zoxide",
        ] {
            fixture.tool(path, trap);
        }
        for cargo in [None, Some(Path::new("cargo"))] {
            let tools = fixture.probe_at_home("missing", Path::new("relative"), cargo);
            assert_eq!(tools.zoxide, Zoxide::NotFound);
        }
        assert!(!fixture.path("probe-ran").exists());
    }

    #[test]
    fn non_executable_files_are_missing_and_failed_version_checks_stay_unavailable() {
        let fixture = Fixture::new();
        let broken = fixture.tool("bin/zoxide", b"#!/bin/sh\nexit 1\n");
        let fallback = fixture.tool("home/.local/bin/zoxide", VERSION);
        let bin = fixture.path("bin");
        let bin = bin.to_str().unwrap();
        assert_eq!(fixture.probe(bin, None).zoxide, Zoxide::Failed);
        fs::set_permissions(broken, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fixture.probe(bin, None).zoxide, runs(&fallback));
        fs::remove_file(fallback).unwrap();
        assert_eq!(fixture.probe(bin, None).zoxide, Zoxide::NotFound);
    }
}
