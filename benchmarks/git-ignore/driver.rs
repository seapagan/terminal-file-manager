use std::{
    fs, hint::black_box, os::unix::ffi::OsStrExt, path::Path, sync::atomic::AtomicBool,
    time::Instant,
};

use russh::keys::PublicKey;
use russh_sftp::protocol::{FileType, SftpString};

use crate::{
    fs::{IgnoreContext, rules},
    ssh::{Credentials, Session},
};

fn context(root: &Path) -> IgnoreContext {
    IgnoreContext {
        global_file: Some(root.join("global-ignore")),
        discover_global: false,
    }
}

fn checksum<'a>(rows: impl Iterator<Item = (&'a [u8], bool, bool)>) -> u64 {
    rows.flat_map(|(name, directory, ignored)| {
        name.iter()
            .copied()
            .chain([0, u8::from(directory), u8::from(ignored)])
    })
    .fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn bench_match(root: &Path, leaf: &Path) {
    let mut entries: Vec<_> = fs::read_dir(leaf)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), entry.file_type().unwrap().is_dir())
        })
        .collect();
    entries.sort_unstable();
    let loops = (1_000_000 / entries.len()).max(1);
    let start = Instant::now();
    let (rules, errors) = rules::load(leaf, &context(root));
    let prep = start.elapsed().as_secs_f64() * 1000.0;
    assert!(errors.is_empty(), "{errors:?}");
    let rules = rules.unwrap();
    let mut path = Vec::new();
    let mut outcomes = vec![false; entries.len()];
    for (name, directory) in &entries {
        rules.ignored(name.as_bytes(), *directory, &mut path);
    }
    let start = Instant::now();
    let mut count = 0;
    for _ in 0..loops {
        for ((name, directory), ignored) in entries.iter().zip(&mut outcomes) {
            *ignored = black_box(&rules).ignored(black_box(name.as_bytes()), *directory, &mut path);
            count += usize::from(*ignored);
        }
        black_box(&outcomes);
    }
    let elapsed = start.elapsed().as_secs_f64();
    let checksum = checksum(
        entries
            .iter()
            .zip(&outcomes)
            .map(|((name, directory), ignored)| (name.as_bytes(), *directory, *ignored)),
    );
    println!(
        "match,{},{prep:.6},{:.6},{count},{checksum:016x}",
        entries.len(),
        (entries.len() * loops) as f64 / elapsed
    );
}

fn bench_native(root: &Path, leaf: &Path) {
    let cancelled = AtomicBool::new(false);
    for rep in 0..5 {
        let start = Instant::now();
        let mut snap = crate::fs::list(leaf, &context(root), &cancelled).unwrap();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert!(snap.errors.is_empty(), "{:?}", snap.errors);
        let count = snap
            .entries
            .iter()
            .filter(|row| row.ignored == Some(true))
            .count();
        snap.entries
            .sort_unstable_by(|left, right| left.name.cmp(&right.name));
        let checksum = checksum(snap.entries.iter().map(|entry| {
            (
                entry.name.as_bytes(),
                entry.may_recurse(),
                entry.ignored.unwrap(),
            )
        }));
        println!(
            "native,{rep},{},{elapsed:.6},{count},{checksum:016x}",
            snap.entries.len()
        );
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
        let mut rows: Vec<(SftpString, bool)> = rows
            .map(|row| (row.file_name(), row.file_type() == FileType::Dir))
            .collect();
        let listing = start.elapsed().as_secs_f64() * 1000.0;
        rows.sort_unstable_by(|(left, _), (right, _)| left.as_bytes().cmp(right.as_bytes()));
        for (mode, refresh) in [("cold", true), ("warm", false)] {
            let (_sender, cancelled) = tokio::sync::oneshot::channel();
            let start = Instant::now();
            let ignored = session
                .sftp_ignore(&path, &rows, refresh, cancelled)
                .await
                .unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let checksum =
                checksum(rows.iter().map(|(name, directory)| {
                    (name.as_bytes(), *directory, ignored.contains(name))
                }));
            println!(
                "sftp,{rep},{mode},{},{listing:.6},{elapsed:.6},{},{checksum:016x}",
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
