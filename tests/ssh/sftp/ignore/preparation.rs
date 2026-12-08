use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_oversized_pattern_is_unknown_and_a_later_valid_refresh_succeeds() {
    let (release, gate) = oneshot::channel();
    release.send(()).unwrap();
    let (files, _reads) = Files::new(gate);
    let (peer, session, mut pool, _events) = setup(files.clone(), Subsystem::default()).await;
    let path = under_home(b".gitignore");
    files
        .contents
        .lock()
        .unwrap()
        .insert(path.clone(), vec![b'a'; 64 * 1024 + 1]);
    pool.submit(request(HOME, true, &[b"ignored"]));
    let error = classification(&mut pool).unwrap_err();
    assert!(error.contains("Git rule preparation rule line"), "{error}");
    files
        .contents
        .lock()
        .unwrap()
        .insert(path, b"ignored\n".to_vec());
    pool.submit(request(HOME, true, &[b"ignored"]));
    assert_eq!(excluded(&mut pool), Some(names(&[b"ignored"])));
    close_fixture(peer, session, pool).await;
}
