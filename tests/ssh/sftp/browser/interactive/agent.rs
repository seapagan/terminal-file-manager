use super::*;
use crate::sftp::browser::pooling;
use russh::keys::agent::client::AgentClient;

pub(crate) async fn continues_after_a_refused_agent_signature(
    agent: &mut AgentClient<tokio::net::UnixStream>,
) {
    use russh::keys::agent::Constraint;

    let refused = fixture_key(3);
    let accepted = fixture_key(2);
    agent.remove_identity(refused.public_key()).await.unwrap();
    agent.remove_identity(accepted.public_key()).await.unwrap();
    agent
        .add_identity(&refused, &[Constraint::Confirm])
        .await
        .unwrap();
    agent.add_identity(&accepted, &[]).await.unwrap();
    assert!(matches!(
        agent
            .sign_request(
                &refused.public_key().clone().into(),
                None,
                b"fixture probe".to_vec()
            )
            .await,
        Err(russh::keys::Error::AgentFailure)
    ));
    continues_after_refused_agent_signature(&refused, &accepted).await;
    agent.remove_identity(refused.public_key()).await.unwrap();
    agent.remove_identity(accepted.public_key()).await.unwrap();
    agent.add_identity(&refused, &[]).await.unwrap();
    agent.add_identity(&accepted, &[]).await.unwrap();
}

async fn continues_after_refused_agent_signature(
    refused: &russh::keys::PrivateKey,
    accepted: &russh::keys::PrivateKey,
) {
    let (seen, mut offers) = mpsc::unbounded_channel();
    let (events, _events) = mpsc::unbounded_channel();
    let peer = Peer::start_with(Subsystem {
        key_offers: Some(seen),
        events: Some(events),
        ..Default::default()
    })
    .await;
    let home = pooling::listing_home(&peer);
    let ssh = home.root.path().join(".ssh");
    refused
        .public_key()
        .write_openssh_file(ssh.join("first.pub"))
        .unwrap();
    accepted
        .public_key()
        .write_openssh_file(ssh.join("second.pub"))
        .unwrap();
    fs::write(ssh.join("config"), format!(
        "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentitiesOnly yes\nIdentityFile ~/.ssh/first.pub\nIdentityFile ~/.ssh/second.pub\n", peer.port,
    )).unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\t\x1b[C\x1b[C\x1b[C\r"),
        ("SSH read-only", "q"),
    ]);
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        refused.public_key().key_data()
    );
    assert_eq!(
        offers.try_recv().unwrap().key_data(),
        accepted.public_key().key_data()
    );
    assert!(offers.try_recv().is_err());
    peer.server_finished().await.unwrap();
}

pub(crate) async fn explicit_agent_does_not_offer_a_disk_identity() {
    let (sender, mut offers) = mpsc::unbounded_channel();
    let (events, _events) = mpsc::unbounded_channel();
    let peer = Peer::start_with_keys(
        [Subsystem {
            key_offers: Some(sender),
            events: Some(events),
            ..Default::default()
        }],
        russh::Preferred::DEFAULT,
        None,
        crate::PeerKeys {
            host: 1,
            clients: vec![2, 4],
            forward: None,
        },
    )
    .await;
    let home = pooling::listing_home(&peer);
    let ssh = home.root.path().join(".ssh");
    fixture_key(4)
        .write_openssh_file(ssh.join("configured"), LineEnding::LF)
        .unwrap();
    fs::write(
        ssh.join("config"),
        format!(
            "Host lab\nHostName 127.0.0.1\nPort {}\nUser {USER}\nIdentityFile ~/.ssh/configured\n",
            peer.port,
        ),
    )
    .unwrap();
    home.run(&[
        ("local-marker", "\x1bs"),
        ("Authentication", "lab\t\x1b[C\x1b[C\x1b[C\r"),
        ("SSH read-only", "q"),
    ]);
    let offered: Vec<_> = std::iter::from_fn(|| offers.try_recv().ok()).collect();
    let offered: Vec<_> = offered.iter().map(|key| key.key_data()).collect();
    assert!(offered.contains(&fixture_key(2).public_key().key_data()));
    assert!(!offered.contains(&fixture_key(4).public_key().key_data()));
    peer.server_finished().await.unwrap();
}
