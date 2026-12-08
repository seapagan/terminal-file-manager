use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_recovery_keeps_jump_password_when_a_key_becomes_available() {
    let (target, (_events, mut listings)) = traced_destination().await;
    let jump = gateway(3, Some(target.port), None, [(), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), jump.port).await;
    let home = profile(
        &target,
        &[("first", &jump, proxy.port, 3, "publickey,password")],
        "first",
    );
    let identity = home.root.path().join(".ssh/first-key");
    fs::remove_file(&identity).unwrap();
    let password = format!("{PASSWORD}\r");
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[
        OPEN[0],
        OPEN[1],
        ("SSH password authentication", &password),
        ("SSH read-only", ""),
    ]);
    completed_listing(&mut listings, "initial", HOME).await;
    fixture_key(3)
        .write_openssh_file(identity, LineEnding::LF)
        .unwrap();
    proxy.change(Route::Relay);
    browser.until(&[("disconnected", "")]);
    assert_eq!(proxy.attempts(), 1);

    browser.send(b"\x1bs");
    browser.until(&[
        ("SSH connection", "\t\r"),
        ("Reconnect to SSH", "\r"),
        ("SSH password authentication", &password),
        ("SSH connection restored", ""),
    ]);
    completed_listing(&mut listings, "recovered", HOME).await;
    browser.send(b"q");
    browser.finish(&[]);
    assert_eq!(proxy.attempts(), 2);
    assert_eq!(jump.attempts.load(std::sync::atomic::Ordering::Relaxed), 2);
    target.server_finished().await.unwrap();
    jump.server_finished().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_recovery_unlocks_the_original_key_and_rejects_a_replacement() {
    let (target, (_events, mut listings)) = traced_destination().await;
    let jump = gateway(2, Some(target.port), None, [(), (), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), jump.port).await;
    let home = profile(
        &target,
        &[("first", &jump, proxy.port, 2, "publickey")],
        "first",
    );
    let (identity, alternate) = encrypted_profile(&home);
    let passphrase = ("SSH private key passphrase", "jump fixture passphrase\r");
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[OPEN[0], OPEN[1], passphrase, ("SSH read-only", "")]);
    completed_listing(&mut listings, "initial", HOME).await;

    fixture_key(2)
        .write_openssh_file(alternate, LineEnding::LF)
        .unwrap();
    reconnect(&mut browser, &proxy);
    browser.until(&[passphrase, ("SSH connection restored", "")]);
    completed_listing(&mut listings, "recovered", HOME).await;

    fixture_key(3)
        .write_openssh_file(identity, LineEnding::LF)
        .unwrap();
    reconnect(&mut browser, &proxy);
    browser.finish(&[("SSH private key changed", "\t\rq")]);
    assert_eq!(proxy.attempts(), 3);
    assert!(
        listings.try_recv().is_err(),
        "an extra listing reached the destination"
    );
    // Both destination transports were cut by the proxy. The last jump
    // closes before authentication. Require the server tasks to terminate.
    let _ = target.server_finished().await;
    let _ = jump.server_finished().await;
}

fn encrypted_profile(home: &Home) -> (std::path::PathBuf, std::path::PathBuf) {
    let ssh = home.root.path().join(".ssh");
    let config = ssh.join("config");
    let text = fs::read_to_string(&config).unwrap().replace(
        "IdentityFile ~/.ssh/first-key",
        "IdentityFile ~/.ssh/new-key\nIdentityFile ~/.ssh/first-key",
    );
    fs::write(config, text).unwrap();
    let identity = ssh.join("first-key");
    crate::encrypted_fixture_key("jump fixture passphrase")
        .write_openssh_file(&identity, LineEnding::LF)
        .unwrap();
    (identity, ssh.join("new-key"))
}

fn reconnect(browser: &mut Browser, proxy: &Proxy) {
    proxy.change(Route::Relay);
    browser.until(&[("disconnected", "")]);
    browser.send(b"\x1bs");
    browser.until(&[("SSH connection", "\t\r"), ("Reconnect to SSH", "\r")]);
}

#[cfg(unix)]
pub(crate) async fn agent_recovery_does_not_fall_back_to_a_private_key(
    agent: &mut russh::keys::agent::client::AgentClient<tokio::net::UnixStream>,
) {
    let (target, _events) = destination([()]).await;
    let jump = gateway(2, Some(target.port), None, [(), ()]).await;
    let proxy = Proxy::start("127.0.0.1".into(), jump.port).await;
    let home = profile(
        &target,
        &[("first", &jump, proxy.port, 2, "publickey")],
        "first",
    );
    let config = home.root.path().join(".ssh/config");
    let text = fs::read_to_string(&config).unwrap().replace(
        "IdentityFile ~/.ssh/first-key\nIdentityAgent none",
        "IdentityFile ~/.ssh/first-key",
    );
    fs::write(config, text).unwrap();
    let identity = home.root.path().join(".ssh/first-key");
    fs::remove_file(&identity).unwrap();
    let mut browser = Browser::new(home.command(), b"\x1b[?1049l");
    browser.until(&[OPEN[0], OPEN[1], ("SSH read-only", "")]);
    let key = fixture_key(2);
    agent.remove_identity(key.public_key()).await.unwrap();
    key.write_openssh_file(identity, LineEnding::LF).unwrap();
    proxy.change(Route::Relay);
    browser.finish(&[("SSH reconnect authentication failed", "q")]);
    assert_eq!(proxy.attempts(), 2);
    agent.add_identity(&key, &[]).await.unwrap();
    let _ = target.server_finished().await;
    let _ = jump.server_finished().await;
}
