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
    let mut repo = Repository::new();
    repo.global = repo.path.join("custom excludes");
    fs::write(&repo.global, "from-config\n").unwrap();
    repo.run(
        &repo.path,
        &["config", "core.excludesFile", "custom excludes"],
    );
    fs::write(repo.path.join("from-config"), "").unwrap();
    fs::write(repo.path.join("untouched"), "").unwrap();
    let paths: &[&[u8]] = &[b"from-config", b"untouched"];
    let ignored = oracle(&repo, paths);
    let snapshot = list(
        &repo.path,
        &IgnoreContext::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    for name in paths {
        let row = snapshot
            .entries
            .iter()
            .find(|row| row.name.as_encoded_bytes() == *name)
            .unwrap();
        assert_eq!(row.ignored, Some(ignored.contains(*name)), "{name:?}");
    }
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
