//! Stock Git oracle cases for the ignore suite adapted from lsplus's MIT-licensed tests.

use super::*;
use std::collections::{HashMap, HashSet};

#[test]
fn generated_rule_and_path_interactions_agree_with_git() {
    let repo = Repository::new();
    for pattern in [
        "item-?.out",
        "**/artifacts/item-[!ab].out",
        "a/***/artifacts/item-[[:digit:]].out",
        "/a/**/artifacts/item-[^0-7].out",
        "**/item-*.out",
        "a/*/**/artifacts/item-[a-c].out",
    ] {
        let paths = generated_paths(&repo, pattern);
        compare_paths(
            &repo,
            paths
                .iter()
                .map(|path| Path::new(path).as_os_str().as_encoded_bytes()),
            pattern,
        );
    }
}

fn generated_paths(repo: &Repository, pattern: &str) -> Vec<String> {
    let names = [
        "item-6.out",
        "item-07.out",
        "item-8.out",
        "item-a.out",
        "item-c.out",
        "ignore.txt",
    ];
    let dirs = [
        "artifacts",
        "a/artifacts",
        "a/b/artifacts",
        "a/b/c/artifacts",
    ];
    fs::write(&repo.global, "ignore.txt\n").unwrap();
    fs::write(repo.path.join(".git/info/exclude"), "!ignore.txt\n").unwrap();
    fs::write(repo.path.join(".gitignore"), format!("{pattern}\na/b/c/\n")).unwrap();
    fs::create_dir_all(repo.path.join("a/b/c/artifacts")).unwrap();
    fs::write(repo.path.join("a/.gitignore"), "!item-6.out\n").unwrap();
    fs::write(
        repo.path.join("a/b/.gitignore"),
        "item-6.out\n!item-8.out\n",
    )
    .unwrap();
    fs::write(repo.path.join("a/b/c/.gitignore"), "!item-*.out\n").unwrap();
    dirs.iter()
        .flat_map(|dir| {
            names.map(|name| {
                let path = format!("{dir}/{name}");
                fs::create_dir_all(repo.path.join(dir)).unwrap();
                fs::write(repo.path.join(&path), "").unwrap();
                path
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn raw_file_and_rule_bytes_and_evaluation_cases_agree_with_git() {
    let repo = Repository::new();
    let rules = b"\xef\xbb\xbf# header\r\n/anchored\nblocked/\n!blocked/keep\n**/cache/**\nlogs/**/debug?.txt\n*.log\n!keep.log\n\\#tag\n\\!flag\nspace\\  \ntab\t\nraw-?.bin\nexact-\xff\n/path/*.txt\n/path/*/nested\n/path/a\\\\b\n/dir-only/\nneg-[!a-c].txt\ncaret-[^a-c].txt\nclass-[[:digit:]].txt\n[abc\n{a,b\n$literal\n!$keep\nfoo/**/**/bar\ntri/***/name\nends[-a].dat\nendback\\\nspace2\\\\  \nfold.txt\ntrim  \nwild?space\n";
    fs::write(repo.path.join(".gitignore"), rules).unwrap();
    fs::write(&repo.global, "*.swp\npriority.dat\n").unwrap();
    fs::write(
        repo.path.join(".git/info/exclude"),
        "repo.tmp\n!priority.dat\n",
    )
    .unwrap();
    fs::create_dir(repo.path.join("sub")).unwrap();
    fs::write(
        repo.path.join("sub/.gitignore"),
        "!override.log\n/only\npriority.dat\n!override.swp\n",
    )
    .unwrap();
    populate(&repo, EVALUATION_PATHS);
    compare_paths(&repo, EVALUATION_PATHS.iter().copied(), "evaluation corpus");
}

#[cfg(target_os = "linux")]
const EVALUATION_PATHS: &[&[u8]] = &[
    b"anchored",
    b"sub/anchored",
    b"blocked/keep",
    b"blocked/other",
    b"root/cache/a",
    b"cache",
    b"root/cache",
    b"logs/debug1.txt",
    b"logs/a/b/debugX.txt",
    b"logs/debug99.txt",
    b"debug1.txt",
    b"error.log",
    b"keep.log",
    b"sub/override.log",
    b"sub/errors.log",
    b"sub/only",
    b"only",
    b"#tag",
    b"!flag",
    b"space ",
    b"space",
    b"tab\t",
    b"tab",
    b"raw-\xff.bin",
    b"raw-\xef\xbf\xbd.bin",
    b"path/a\\b.txt",
    b"path/a\\nested",
    b"path/a/nested",
    b"path/a\\b",
    b"dir-only/child",
    b"sub/dir-only",
    b"neg-z.txt",
    b"neg-b.txt",
    b"caret-a.txt",
    b"caret-z.txt",
    b"class-7.txt",
    b"class-d.txt",
    b"[abc",
    b"$literal",
    b"$keep",
    b"foo/bar",
    b"foo/a/b/bar",
    b"tri/a/name",
    b"tri/a/b/name",
    b"ends-.dat",
    b"endsa.dat",
    b"endback",
    b"endback\\",
    b"space2\\",
    b"space2\\ ",
    b"FOLD.TXT",
    b"fold.txt",
    b"trim",
    b"trim  ",
    b"wild\nspace",
    b"anything.swp",
    b"sub/override.swp",
    b"repo.tmp",
    b"priority.dat",
    b"sub/priority.dat",
    b"exact-\xff",
    b"{a,b",
];

#[cfg(target_os = "linux")]
fn populate(repo: &Repository, paths: &[&[u8]]) {
    for name in paths {
        let path = repo.path.join(native(name));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if !path.is_dir() {
            fs::write(path, "").unwrap();
        }
    }
}

fn compare_paths<'a>(repo: &Repository, paths: impl Iterator<Item = &'a [u8]>, case: &str) {
    let paths: Vec<_> = paths.collect();
    let ignored = oracle(repo, &paths);
    let context = IgnoreContext {
        global_file: Some(repo.global.clone()),
        discover_global: false,
    };
    let mut snapshots = HashMap::new();
    for bytes in paths {
        let absolute = repo.path.join(native(bytes));
        let parent = absolute.parent().unwrap();
        let snapshot = snapshots
            .entry(parent.to_owned())
            .or_insert_with(|| list(parent, &context, &AtomicBool::new(false)).unwrap());
        assert!(snapshot.errors.is_empty(), "{:?}", snapshot.errors);
        let row = snapshot
            .entries
            .iter()
            .find(|entry| *entry.local_path() == absolute)
            .unwrap();
        assert_eq!(
            row.ignored,
            Some(ignored.contains(bytes)),
            "{case}: {absolute:?}"
        );
    }
}

fn native(bytes: &[u8]) -> &Path {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    Path::new(std::str::from_utf8(bytes).unwrap())
}

#[test]
fn directory_links_use_the_physical_git_checkout_and_keep_the_browser_path() {
    let repo = Repository::new();
    let other = Repository::new();
    let nested = repo.path.join("physical");
    let outside = repo.temp.path().join("outside");
    fs::create_dir(&nested).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(
        repo.path.join(".gitignore"),
        "/physical/target\n/outside/target\n",
    )
    .unwrap();
    fs::write(other.path.join(".gitignore"), "/target\n").unwrap();
    for (name, target, ignored) in [
        ("internal", nested.as_path(), true),
        ("cross", other.path.as_path(), true),
        ("outside", outside.as_path(), false),
    ] {
        let alias = repo.path.join(name);
        fs::write(target.join("target"), "").unwrap();
        super::directory_link(target, &alias);
        let oracle = repo
            .command(&alias)
            .args(["check-ignore", "--no-index", "target"])
            .output()
            .unwrap();
        assert_eq!(oracle.status.code(), Some(if ignored { 0 } else { 128 }));
        let snapshot = list(&alias, &IgnoreContext::isolated(), &AtomicBool::new(false)).unwrap();
        assert_eq!(snapshot.path, alias);
        assert!(snapshot.errors.is_empty(), "{:?}", snapshot.errors);
        let entry = snapshot
            .entries
            .iter()
            .find(|row| row.name == "target")
            .unwrap();
        assert_eq!(*entry.local_path(), alias.join("target"), "{name}");
        assert_eq!(entry.ignored, Some(ignored), "{name}");
    }
}

fn oracle(repo: &Repository, paths: &[&[u8]]) -> HashSet<Vec<u8>> {
    let mut child = repo
        .command(&repo.path)
        .args(["check-ignore", "--no-index", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = paths.join(&0);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&input).unwrap();
    stdin.write_all(&[0]).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(matches!(output.status.code(), Some(0 | 1)), "{output:?}");
    output
        .stdout
        .split(|&byte| byte == 0)
        .filter(|v| !v.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[test]
fn automatic_discovery_reads_the_checkouts_configured_exclude_file() {
    if let Ok(expected) = std::env::var(CONFIG_CHILD) {
        check_native_config_discovery(&expected);
        return;
    }
    let repo = config_repository();
    fs::write(repo.path.join("custom excludes"), "from-config\n").unwrap();
    repo.run(
        &repo.path,
        &["config", "core.excludesFile", "custom excludes"],
    );
    compare_config_discovery(&repo, &[], Some("from-config"));
}

const CONFIG_CHILD: &str = "TFM_FIXTURE_GITIGNORE_CONFIG";
const CONFIG_PROBES: &[&str] = &[
    "from-config",
    "from-home",
    "from-override",
    "from-system",
    "from-xdg",
    "untouched",
];

fn config_repository() -> Repository {
    let repo = Repository::new();
    for name in CONFIG_PROBES {
        fs::write(repo.path.join(name), "").unwrap();
    }
    repo
}

fn check_native_config_discovery(expected: &str) {
    let snapshot = list(
        &std::env::current_dir().unwrap(),
        &IgnoreContext::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        snapshot.errors.is_empty(),
        expected != "invalid",
        "{:?}",
        snapshot.errors
    );
    for &name in CONFIG_PROBES {
        let row = snapshot
            .entries
            .iter()
            .find(|row| row.name == name)
            .unwrap();
        assert_eq!(
            row.ignored,
            (expected != "invalid").then_some(name == expected),
            "{name:?}"
        );
    }
}

fn compare_config_discovery(repo: &Repository, vars: &[(&str, &OsStr)], expected: Option<&str>) {
    let mut stock = repo.isolated_command("git", &repo.path);
    stock
        .env_remove("GIT_CONFIG_GLOBAL")
        .envs(vars.iter().copied());
    let actual = stock
        .args(["check-ignore", "--no-index", "--"])
        .args(CONFIG_PROBES)
        .output()
        .unwrap();
    match expected {
        Some(name) => {
            assert_eq!(
                actual.status.code(),
                Some(i32::from(name.is_empty())),
                "{actual:?}"
            );
            assert_eq!(actual.stdout.trim_ascii(), name.as_bytes());
        }
        None => assert_eq!(actual.status.code(), Some(128), "{actual:?}"),
    }
    // Relaunch this test binary with isolated Git configuration and an exact test filter.
    // The executable path is used only by this fixture, outside production security decisions.
    // nosemgrep: rust.lang.security.current-exe.current-exe
    let mut native = repo.isolated_command(std::env::current_exe().unwrap(), &repo.path);
    let result = native
        .env_remove("GIT_CONFIG_GLOBAL")
        .envs(vars.iter().copied())
        .env(CONFIG_CHILD, expected.unwrap_or("invalid"))
        .args([
            "--exact",
            "compatibility::automatic_discovery_reads_the_checkouts_configured_exclude_file",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
}

#[test]
fn global_and_system_environment_select_config_sources_like_git() {
    let repo = config_repository();
    let home = repo.temp.path();
    fs::write(
        home.join(".gitconfig"),
        "[core]\nexcludesFile = home-ignore\n",
    )
    .unwrap();
    fs::write(repo.path.join("home-ignore"), "from-home\n").unwrap();
    fs::write(repo.path.join("system-ignore"), "from-system\n").unwrap();
    fs::write(repo.path.join("override-ignore"), "from-override\n").unwrap();
    fs::create_dir(home.join("git")).unwrap();
    fs::write(home.join("git/ignore"), "from-xdg\n").unwrap();
    let global = home.join("override");
    fs::write(&global, "[core]\nexcludesFile = override-ignore\n").unwrap();
    let system = home.join("system");
    fs::write(&system, "[core]\nexcludesFile = system-ignore\n").unwrap();
    let absent = home.join("missing");
    for (global, no_system, expected) in [
        (None, "false", "from-home"),
        (Some(global.as_os_str()), "false", "from-override"),
        (Some(absent.as_os_str()), "false", "from-system"),
        (Some(OsStr::new("")), "false", "from-system"),
        (Some(absent.as_os_str()), "YeS", "from-xdg"),
        (Some(absent.as_os_str()), "0x1", "from-xdg"),
        (Some(absent.as_os_str()), " +0X1K", "from-xdg"),
        (Some(absent.as_os_str()), "-010m", "from-xdg"),
        (Some(absent.as_os_str()), "-2G", "from-xdg"),
        (Some(absent.as_os_str()), "0k", "from-system"),
    ] {
        let mut vars = vec![
            ("GIT_CONFIG_SYSTEM", system.as_os_str()),
            ("GIT_CONFIG_NOSYSTEM", OsStr::new(no_system)),
        ];
        vars.extend(global.map(|path| ("GIT_CONFIG_GLOBAL", path)));
        compare_config_discovery(&repo, &vars, Some(expected));
    }
    for invalid in ["invalid", "08", "0x+1", "2G", "-2147483649"] {
        compare_config_discovery(&repo, &[("GIT_CONFIG_NOSYSTEM", OsStr::new(invalid))], None);
    }
}

#[test]
fn null_config_overrides_leave_other_ignore_sources_available() {
    let repo = config_repository();
    let home = repo.temp.path();
    fs::create_dir(home.join("git")).unwrap();
    for config in [".gitconfig", "git/config"] {
        fs::write(home.join(config), "[core]\nexcludesFile = home-ignore\n").unwrap();
    }
    fs::write(repo.path.join("home-ignore"), "from-home\n").unwrap();
    fs::write(home.join("git/ignore"), "from-xdg\n").unwrap();
    fs::write(repo.path.join("local-ignore"), "from-config\n").unwrap();

    #[cfg(unix)]
    let null_paths = ["/dev/null"];
    #[cfg(windows)]
    let null_paths = ["/dev/null", "nul"];
    for path in null_paths {
        let vars = [
            ("GIT_CONFIG_GLOBAL", OsStr::new(path)),
            ("GIT_CONFIG_SYSTEM", OsStr::new(path)),
            ("GIT_CONFIG_NOSYSTEM", OsStr::new("0")),
        ];
        compare_config_discovery(&repo, &vars, Some("from-xdg"));
        repo.run(&repo.path, &["config", "core.excludesFile", "local-ignore"]);
        compare_config_discovery(&repo, &vars, Some("from-config"));
        repo.run(&repo.path, &["config", "--unset", "core.excludesFile"]);
    }
}

#[test]
fn explicit_null_excludes_disables_inherited_rules_like_git() {
    let repo = config_repository();
    let home = repo.temp.path();
    fs::write(
        home.join(".gitconfig"),
        "[core]\nexcludesFile = home-ignore\n",
    )
    .unwrap();
    fs::write(repo.path.join("home-ignore"), "from-home\n").unwrap();
    fs::write(repo.path.join(".gitignore"), "from-config\n").unwrap();

    #[cfg(unix)]
    let null_paths = ["/dev/null"];
    #[cfg(windows)]
    let null_paths = ["/dev/null", "nul"];
    for path in null_paths {
        repo.run(&repo.path, &["config", "core.excludesFile", path]);
        compare_config_discovery(&repo, &[], Some("from-config"));
    }
}

#[test]
fn invalid_excludes_config_fails_closed_and_empty_values_disable_inheritance() {
    let repo = config_repository();
    fs::write(
        repo.temp.path().join(".gitconfig"),
        "[core]\nexcludesFile = home-ignore\n",
    )
    .unwrap();
    fs::write(repo.path.join("home-ignore"), "from-home\n").unwrap();
    let local = repo.path.join(".git/config");
    let original = fs::read_to_string(&local).unwrap();
    for setting in [
        "excludesFile",
        "excludesFile = \"unfinished",
        "excludesFile = \\q",
    ] {
        fs::write(&local, format!("{original}\n[core]\n{setting}\n")).unwrap();
        compare_config_discovery(&repo, &[], None);
    }
    fs::write(&local, format!("{original}\n[core]\nexcludesFile =\n")).unwrap();
    compare_config_discovery(&repo, &[], Some(""));
    fs::write(
        repo.temp.path().join(".gitconfig"),
        "[core]\nexcludesFile = \"unfinished\n",
    )
    .unwrap();
    compare_config_discovery(&repo, &[], None);
}

#[test]
fn named_character_classes_agree_with_git() {
    let repo = Repository::new();
    repo.run(&repo.path, &["config", "core.ignoreCase", "false"]);
    let names: &[&[u8]] = &[
        b"pA.dat", b"pd.dat", b"p7.dat", b"p!.dat", b"p .dat", b"pZ.dat",
    ];
    for name in names {
        fs::write(repo.path.join(native(name)), "").unwrap();
    }
    for class in [
        "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space",
        "upper", "xdigit", "unknown",
    ] {
        fs::write(
            repo.path.join(".gitignore"),
            format!("p[[:{class}:]].dat\n"),
        )
        .unwrap();
        compare_paths(&repo, names.iter().copied(), class);
    }
}
