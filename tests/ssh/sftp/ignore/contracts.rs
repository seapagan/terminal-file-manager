use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn git_ignore_discovery_enforces_source_size_and_checkout_depth() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (files, _reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files.clone(), Subsystem::default()).await;

    let rule = b"\nlimit.cache\n";
    let mut contents = b"#\n".repeat((256 * 1024 - rule.len()) / 2);
    if contents.len() + rule.len() < 256 * 1024 {
        contents.push(b'#');
    }
    contents.extend_from_slice(rule);
    let path = under_home(b".gitignore");
    files
        .contents
        .lock()
        .unwrap()
        .insert(path.clone(), contents);
    pool.submit(request(HOME, false, &[b"limit.cache"]));
    assert_eq!(excluded(&mut pool), Some(names(&[b"limit.cache"])));
    files
        .contents
        .lock()
        .unwrap()
        .get_mut(&path)
        .unwrap()
        .push(b'\n');
    pool.submit(request(HOME, true, &[b"limit.cache"]));
    let error = classification(&mut pool).unwrap_err();
    assert!(
        error.contains("Remote Git rule source exceeds 256 KiB"),
        "{error}"
    );

    files.contents.lock().unwrap().remove(&path);
    let deepest = [HOME, &b"/dir".repeat(63)].concat();
    pool.submit(request(
        &[deepest.as_slice(), b"/dir"].concat(),
        true,
        &[b"repo.tmp"],
    ));
    let error = classification(&mut pool).unwrap_err();
    assert!(
        error.contains("Git repository search exceeded the directory depth limit"),
        "{error}"
    );
    pool.submit(request(&deepest, true, &[b"repo.tmp"]));
    assert_eq!(excluded(&mut pool), Some(names(&[b"repo.tmp"])));
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_remote_null_excludes_preserves_repository_rules() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (files, _reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files.clone(), Subsystem::default()).await;
    files.contents.lock().unwrap().extend([
        (under_home(b"NUL"), b"null-file.cache\n".to_vec()),
        (under_home(b"global-ignore"), b"global.cache\n".to_vec()),
        (under_home(b".gitignore"), b"root-only\n".to_vec()),
    ]);
    for (path, expected) in [
        ("/dev/null", Some(names(&[b"repo.tmp", b"root-only"]))),
        (
            "NUL",
            Some(names(&[b"repo.tmp", b"null-file.cache", b"root-only"])),
        ),
        ("/common", None),
    ] {
        files.contents.lock().unwrap().insert(
            b"/common/config".to_vec(),
            format!("[core]\nexcludesFile = {path}\n").into_bytes(),
        );
        pool.submit(request(
            HOME,
            true,
            &[
                b"repo.tmp",
                b"global.cache",
                b"null-file.cache",
                b"root-only",
            ],
        ));
        assert_eq!(excluded(&mut pool), expected, "{path}");
    }
    close_fixture(peer, session, pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nul_uses_the_verified_remote_path_syntax() {
    for windows in [true, false] {
        let (release, gate) = oneshot::channel();
        release.send(()).unwrap();
        let (mut files, _reads) = Files::new(gate);
        Arc::get_mut(&mut files).unwrap().drive_paths = Some(windows);
        files.contents.lock().unwrap().extend([
            (
                b"/C:/fixture/.git/info/exclude".to_vec(),
                b"repository.cache\n".to_vec(),
            ),
            (
                b"/C:/fixture/.git/config".to_vec(),
                b"[core]\nexcludesFile = nUl\n".to_vec(),
            ),
            (b"/C:/fixture/nUl".to_vec(), b"real-file.cache\n".to_vec()),
        ]);
        let (peer, session, mut pool, _events) = setup(files, Subsystem::default()).await;
        pool.submit(request(
            DRIVE_HOME,
            false,
            &[b"repository.cache", b"real-file.cache"],
        ));
        let mut expected = names(&[b"repository.cache"]);
        if !windows {
            expected.insert(b"real-file.cache".to_vec());
        }
        assert_eq!(classification(&mut pool).unwrap(), expected);
        close_fixture(peer, session, pool).await;
    }
}
