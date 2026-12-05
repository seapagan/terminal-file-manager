use std::{
    fs,
    hint::black_box,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

use russh::keys::PublicKey;
use russh_sftp::protocol::{FileType, SftpString};

use crate::{
    fs::{IgnoreContext, rules::Patterns},
    ssh::{Credentials, Session},
};

fn context(root: &Path) -> IgnoreContext {
    IgnoreContext {
        global_file: Some(root.join("global-ignore")),
        discover_global: false,
    }
}

fn layers(root: &Path, leaf: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let source_files = [
        (PathBuf::new(), root.join("global-ignore")),
        (PathBuf::new(), root.join(".git/info/exclude")),
    ]
    .into_iter()
    .chain(
        leaf.ancestors()
            .filter(|path| path.starts_with(root))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|path| {
                (
                    path.strip_prefix(root).unwrap().to_owned(),
                    path.join(".gitignore"),
                )
            }),
    );
    source_files
        .filter_map(|(base, file)| fs::read(file).ok().map(|bytes| (base, bytes)))
        .collect()
}

fn compile(sources: &[(PathBuf, Vec<u8>)]) -> Vec<(PathBuf, Patterns)> {
    sources
        .iter()
        .map(|(base, bytes)| (base.clone(), Patterns::compile(bytes, 512 * 1024).unwrap()))
        .collect()
}

fn matched(rules: &[(PathBuf, Patterns)], path: &Path, directory: bool) -> bool {
    rules
        .iter()
        .rev()
        .find_map(|(base, matcher)| {
            let relative = path.strip_prefix(base).ok()?;
            if relative.as_os_str().is_empty() {
                return None;
            }
            matcher.matched(relative.as_os_str().as_bytes(), directory)
        })
        .unwrap_or(false)
}

fn bench_match(root: &Path, leaf: &Path) {
    let sources = layers(root, leaf);
    let relative: Vec<_> = fs::read_dir(leaf)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.path().strip_prefix(root).unwrap().to_owned(),
                entry.file_type().unwrap().is_dir(),
            )
        })
        .collect();
    let loops = (200_000 / relative.len()).max(1);
    let start = Instant::now();
    let rules = compile(&sources);
    let prep = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let mut count = 0;
    for _ in 0..loops {
        count += relative
            .iter()
            .filter(|(path, dir)| matched(black_box(&rules), black_box(path), *dir))
            .count();
    }
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "match,{},{prep:.6},{:.6},{count}",
        relative.len(),
        (relative.len() * loops) as f64 / elapsed
    );
}

fn bench_native(root: &Path, leaf: &Path) {
    let cancelled = AtomicBool::new(false);
    for rep in 0..5 {
        let start = Instant::now();
        let snap = crate::fs::list(leaf, &context(root), &cancelled).unwrap();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert!(snap.errors.is_empty(), "{:?}", snap.errors);
        let count = snap
            .entries
            .iter()
            .filter(|row| row.ignored == Some(true))
            .count();
        println!("native,{rep},{},{elapsed:.6},{count}", snap.entries.len());
        black_box(snap);
    }
}

async fn bench_sftp(leaf: &Path, port: u16, secrets: &Path) {
    let key = PublicKey::read_openssh_file(secrets.join("host.pub")).unwrap();
    let password = fs::read_to_string(secrets.join("password")).unwrap();
    let session = Session::connect(
        "127.0.0.1",
        port,
        "tfm",
        key,
        Credentials::Password(password.trim()),
    )
    .await
    .unwrap();
    for rep in 0..5 {
        let start = Instant::now();
        let (path, rows) = session
            .list_sftp(Some(leaf.as_os_str().as_bytes()))
            .await
            .unwrap();
        let rows: Vec<(SftpString, bool)> = rows
            .map(|row| (row.file_name(), row.file_type() == FileType::Dir))
            .collect();
        let listing = start.elapsed().as_secs_f64() * 1000.0;
        for (mode, refresh) in [("cold", true), ("warm", false)] {
            let (_sender, cancelled) = tokio::sync::oneshot::channel();
            let start = Instant::now();
            let ignored = session
                .sftp_ignore(&path, &rows, refresh, cancelled)
                .await
                .unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            println!(
                "sftp,{rep},{mode},{},{listing:.6},{elapsed:.6},{}",
                rows.len(),
                ignored.len()
            );
        }
    }
    session.disconnect().await.unwrap();
}

pub fn run() {
    // Skip the executable argument. The remaining arguments select benchmark inputs.
    // nosemgrep: rust.lang.security.args.args
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, root, leaf] if cmd == "match" => bench_match(root.as_ref(), leaf.as_ref()),
        [cmd, root, leaf] if cmd == "native" => bench_native(root.as_ref(), leaf.as_ref()),
        [cmd, leaf, port, secrets] if cmd == "sftp" => {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(bench_sftp(
                    leaf.as_ref(),
                    port.parse().unwrap(),
                    secrets.as_ref(),
                ));
        }
        _ => panic!("invalid benchmark arguments"),
    }
}
