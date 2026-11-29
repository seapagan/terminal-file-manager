use super::*;
use crate::settings::Store;
use crate::{app::App, input::Bindings, settings::Settings};

fn controller(settings: Settings) -> Controller {
    Controller::new(
        App::new(".".into()),
        Bindings::new(&settings.bindings).unwrap(),
        settings,
    )
}

#[test]
fn unreadable_ssh_history_is_reported_without_replacing_it_or_retrying() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ssh-history");
    std::fs::create_dir(&path).unwrap();
    let conf = Configuration::load(Some(root.path().join("config.toml"))).unwrap();
    let mut c = controller(conf.preferences());
    conf.load_ssh_history(&mut c);
    assert!(c.app.ssh_history.entries().is_empty());
    assert!(
        c.app.notifications.history[0]
            .text
            .contains("read recent SSH hosts")
    );
    c.ssh_history_update =
        crate::ssh::endpoint::Endpoint::parse("user@host").map(history::Recent::Manual);
    assert!(conf.synchronize_ssh_history(&mut c));
    assert!(!conf.synchronize_ssh_history(&mut c));
    assert!(
        c.app.notifications.history[1]
            .text
            .contains("save recent SSH hosts")
    );
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(path).unwrap().count(), 0);
}

#[test]
fn failed_profile_save_keeps_the_existing_file_and_reports_a_notification() {
    use crate::ssh::{
        dialog::Method,
        profiles::{Change, Profile},
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ssh-hosts.toml");
    let original = "[[hosts]]\nname='work'\nendpoint='user@server'\n";
    std::fs::write(&path, original).unwrap();
    let conf = Configuration::load(Some(root.path().join("config.toml"))).unwrap();
    let mut c = controller(conf.preferences());
    c.ssh_profile_change = Some(HostChange::Profiles(
        Change::Add(Profile {
            name: "work".into(),
            endpoint: "other@server".into(),
            authentication: Method::Password,
            identity_file: None,
        }),
        None,
    ));
    assert!(conf.synchronize_ssh_profiles(&mut c));
    assert!(!conf.synchronize_ssh_profiles(&mut c));
    assert!(
        c.app.notifications.history[0]
            .text
            .contains("already uses this name")
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    assert_eq!(c.app.ssh_profiles[0].endpoint, "user@server:22");
}

#[test]
fn promotes_manual_history_and_removes_only_the_recent_saved_reference() {
    use crate::ssh::{
        dialog::Method,
        endpoint::Endpoint,
        history::{Change as RecentChange, Recent},
        profiles::{Change, Profile},
    };
    let root = tempfile::tempdir().unwrap();
    let conf = Configuration::load(Some(root.path().join("config.toml"))).unwrap();
    let mut c = controller(conf.preferences());
    let original = Recent::Manual(Endpoint::parse("user@old").unwrap());
    let edited = Recent::Manual(Endpoint::parse("user@new").unwrap());
    c.ssh_history_update = Some(original.clone());
    assert!(!conf.synchronize_ssh_history(&mut c));
    c.ssh_profile_change = Some(HostChange::History(RecentChange::Replace {
        original,
        replacement: edited.clone(),
    }));
    assert!(conf.synchronize_ssh_profiles(&mut c));
    assert_eq!(c.app.ssh_history.entries(), std::slice::from_ref(&edited));
    let saved = Recent::Managed("Work".into());
    let profile = Profile {
        name: "Work".into(),
        endpoint: "user@new:22".into(),
        authentication: Method::Agent,
        identity_file: None,
    };
    c.ssh_profile_change = Some(HostChange::Profiles(
        Change::Add(profile),
        Some(RecentChange::Replace {
            original: edited,
            replacement: saved.clone(),
        }),
    ));
    assert!(conf.synchronize_ssh_profiles(&mut c));
    assert_eq!(c.app.ssh_history.entries(), std::slice::from_ref(&saved));
    c.ssh_profile_change = Some(HostChange::History(RecentChange::Remove(saved)));
    assert!(conf.synchronize_ssh_profiles(&mut c));
    assert!(c.app.ssh_history.entries().is_empty());
    assert_eq!(c.app.ssh_profiles[0].name, "Work");
}

#[test]
fn completed_no_popup_checks_create_config_and_preserve_omitted_replacement() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("nested/config.toml");
    let mut store = Configuration::load(Some(path.clone())).unwrap();
    let mut c = controller(Settings::default());
    c.check_compound_extensions("0.1.0").unwrap();
    assert!(c.app.compound_extension_review.is_none());
    assert!(!path.exists());
    store.synchronize(&mut c);
    let saved = Store::load(path).unwrap().settings;
    assert_eq!(
        saved.compound_extensions_checked_version.as_deref(),
        Some("0.1.0")
    );
    assert!(saved.compound_extensions.is_none());
    assert!(!c.preferences_changed);
}

#[test]
fn completed_decisions_save_immediately_and_reloads_suppress_the_same_version() {
    use crate::ui;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    for code in [KeyCode::Enter, KeyCode::Esc] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        std::fs::write(&path, "sidebar = true\ncompound_extensions = ['.user.js']").unwrap();
        let mut store = Configuration::load(Some(path.clone())).unwrap();
        let mut c = controller(store.preferences());
        c.check_compound_extensions("0.1.0").unwrap();
        store.synchronize(&mut c);
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("checked_version")
        );
        let g = ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 120, 40));
        c.handle(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            &g,
            std::time::Duration::ZERO,
        );
        store.synchronize(&mut c);
        let mut restarted = controller(Store::load(path).unwrap().settings);
        assert!(restarted.preferences.sidebar);
        assert_eq!(
            restarted.preferences.compound_extensions,
            Some(vec![".user.js".into()])
        );
        restarted.check_compound_extensions("0.1.0").unwrap();
        assert!(restarted.app.compound_extension_review.is_none());
        assert!(!restarted.preferences_changed);
        restarted.check_compound_extensions("0.2.0").unwrap();
        assert!(restarted.app.compound_extension_review.is_some());
    }
}

#[test]
fn skip_does_not_write_or_downgrade_a_newer_marker() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let bytes = "# keep this file untouched\ncompound_extensions_checked_version = '9.0.0'\n";
    std::fs::write(&path, bytes).unwrap();
    let mut store = Configuration::load(Some(path.clone())).unwrap();
    let mut c = controller(store.preferences());
    c.check_compound_extensions("0.1.0").unwrap();
    store.synchronize(&mut c);
    assert_eq!(std::fs::read_to_string(path).unwrap(), bytes);
    assert_eq!(
        c.preferences.compound_extensions_checked_version.as_deref(),
        Some("9.0.0")
    );
}

#[test]
fn approved_replacement_and_cleanup_survive_store_reload_without_materializing_defaults() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    std::fs::write(&path, "sidebar_left = true\ncompound_extensions = []\ncompound_extensions_extend = ['.tar.gz', '.user.js']").unwrap();
    let mut store = Configuration::load(Some(path.clone())).unwrap();
    let mut c = controller(store.preferences());
    c.check_compound_extensions("0.1.0").unwrap();
    for (index, code) in [KeyCode::Char('d'), KeyCode::Char('r')]
        .into_iter()
        .enumerate()
    {
        let g = crate::ui::geometry(&c.app, ratatui::layout::Rect::new(0, 0, 120, 40));
        c.handle(
            Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
            &g,
            std::time::Duration::ZERO,
        );
        store.synchronize(&mut c);
        if index == 0 {
            let pending = Store::load(path.clone()).unwrap().settings;
            assert!(pending.compound_extensions_checked_version.is_none());
            assert_eq!(pending.compound_extensions, Some(vec![]));
        }
    }
    assert!(!c.quit);
    let saved = Store::load(path).unwrap().settings;
    assert!(saved.compound_extensions.is_none());
    assert_eq!(saved.compound_extensions_extend, [".user.js"]);
    assert_eq!(
        saved.compound_extensions_checked_version.as_deref(),
        Some("0.1.0")
    );
    assert!(saved.sidebar_left);
}
