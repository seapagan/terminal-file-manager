use super::*;
use crate::ssh::{dialog::Method, endpoint::Endpoint, history::Recent, profiles::Profile};
use std::{fs, path::Path, sync::mpsc as sync};

fn manual(host: &str) -> Recent {
    Recent::Manual(Endpoint::parse(host).unwrap())
}

fn manage(change: HostChange) -> Command {
    Command::Edit(Box::new(change), Arc::new(()))
}

fn profile(name: &str, endpoint: &str) -> Profile {
    Profile {
        name: name.into(),
        endpoint: endpoint.into(),
        authentication: Method::Agent,
        identity_file: None,
    }
}

fn store(root: &Path) -> Store {
    Store::new(Some(root.join("config.toml")))
}

#[test]
fn unreadable_history_is_reported_and_unchanged_by_a_save() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ssh-history");
    fs::create_dir(&path).unwrap();
    let store = store(root.path());
    let load = store.execute(Command::Load);
    assert!(load.history.is_none());
    assert!(load.errors[0].contains("read recent SSH hosts"));
    let save = store.execute(Command::Recent(manual("user@host")));
    assert!(save.history.is_none());
    assert!(save.errors[0].contains("save recent SSH hosts"));
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
}

#[test]
fn rejected_profile_edits_report_the_error_and_refresh_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ssh-hosts.toml");
    let original = "[[hosts]]\nname='work'\nendpoint='user@server'\n";
    fs::write(&path, original).unwrap();
    let store = store(root.path());
    let result = store.execute(manage(HostChange::Profiles(
        profiles::Change::Add(profile("work", "other@server")),
        None,
    )));
    assert!(result.errors[0].contains("already uses this name"));
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert_eq!(result.profiles.unwrap()[0].endpoint, "user@server:22");
}

#[test]
fn promotes_manual_history_then_removes_only_its_recent_reference() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let original = manual("user@old");
    let edited = manual("user@new");
    let saved = Recent::Managed("Work".into());
    assert!(
        store
            .execute(Command::Recent(original.clone()))
            .errors
            .is_empty()
    );
    let update = store.execute(manage(HostChange::History(history::Change::Replace {
        original,
        replacement: edited.clone(),
    })));
    assert_eq!(
        update.history.unwrap().entries(),
        std::slice::from_ref(&edited)
    );
    let update = store.execute(manage(HostChange::Profiles(
        profiles::Change::Add(profile("Work", "user@new")),
        Some(history::Change::Replace {
            original: edited,
            replacement: saved.clone(),
        }),
    )));
    assert_eq!(
        update.history.unwrap().entries(),
        std::slice::from_ref(&saved)
    );
    let update = store.execute(manage(HostChange::History(history::Change::Remove(saved))));
    assert!(update.history.unwrap().entries().is_empty());
    assert_eq!(
        profiles::load(&root.path().join("ssh-hosts.toml")).unwrap()[0].name,
        "Work"
    );
}

#[test]
fn shutdown_drains_successive_edits_in_order() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let runtime = Runtime::new().unwrap();
    let mut worker = Worker::with_store(&runtime, move |command| store.execute(command));
    let first = profile("work", "a@host:22");
    let second = profile("work", "b@host:22");
    let third = profile("work", "c@host:22");
    let changes = [
        profiles::Change::Add(first.clone()),
        profiles::Change::Edit {
            original: first,
            replacement: second.clone(),
        },
        profiles::Change::Edit {
            original: second,
            replacement: third.clone(),
        },
    ];
    for change in changes {
        assert!(
            worker
                .submit(manage(HostChange::Profiles(change, None)))
                .is_ok()
        );
    }
    worker.shutdown(&runtime, Duration::from_secs(5)).unwrap();
    assert_eq!(
        profiles::load(&root.path().join("ssh-hosts.toml")).unwrap(),
        [third]
    );
}

#[test]
fn shutdown_on_a_started_write_reports_uncertainty_and_abandons_queued_work() {
    let runtime = Runtime::new().unwrap();
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path());
    let (entered, started) = sync::channel();
    let (release, gate) = sync::channel();
    let (returned, finished) = sync::channel();
    let gate = std::sync::Mutex::new(Some(gate));
    let mut worker = Worker::with_store(&runtime, move |command| {
        let gate = gate.lock().unwrap().take();
        let Some(gate) = gate else {
            panic!("a queued edit started after shutdown");
        };
        entered.send(()).unwrap();
        gate.recv_timeout(Duration::from_secs(5)).unwrap();
        let result = store.execute(command);
        returned.send(()).unwrap();
        result
    });
    let first = manual("first@host");
    for recent in [first.clone(), manual("queued@host")] {
        assert!(worker.submit(Command::Recent(recent)).is_ok());
    }
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let failure = worker.shutdown(&runtime, Duration::ZERO).unwrap_err();
    assert!(failure.to_string().contains("may have completed"));
    release.send(()).unwrap();
    finished.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(runtime);
    assert_eq!(
        history::History::load(&root.path().join("ssh-history"))
            .unwrap()
            .entries(),
        [first]
    );
}

#[test]
fn shutdown_can_discard_a_stalled_initial_read() {
    let runtime = Runtime::new().unwrap();
    let (entered, started) = sync::channel();
    let (release, gate) = sync::channel();
    let gate = std::sync::Mutex::new(gate);
    let mut worker = Worker::with_store(&runtime, move |_| {
        entered.send(()).unwrap();
        gate.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        Update::default()
    });
    assert!(worker.submit(Command::Load).is_ok());
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    worker.shutdown(&runtime, Duration::ZERO).unwrap();
    release.send(()).unwrap();
}
