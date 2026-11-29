//! Runtime configuration owns storage and nonfatal save policy.
use super::{Settings, Store};
use crate::{input::Controller, notifications::Severity, ssh::history::History};
use std::path::PathBuf;

/// The application requests configuration operations without managing files or recovery.
pub struct Configuration {
    path: Option<PathBuf>,
    settings: Settings,
    save_requested: bool,
}

impl Configuration {
    /// Load the platform's preferences without hiding invalid or inaccessible files.
    ///
    /// # Errors
    /// Returns the affected path and the read or validation diagnostic.
    pub fn open() -> Result<Self, String> {
        Self::load(super::config_path())
    }

    /// Use an explicit location, or retain defaults when no user directory is available.
    /// Missing files are scheduled for creation when notifications become available.
    ///
    /// # Errors
    /// Existing invalid or inaccessible configuration is a strict startup error.
    pub fn load(path: Option<PathBuf>) -> Result<Self, String> {
        let (settings, save_requested) = match &path {
            Some(path) => {
                let (store, missing) = Store::load_state(path.clone())?;
                (store.settings, missing)
            }
            None => (Settings::default(), true),
        };
        Ok(Self {
            path,
            settings,
            save_requested,
        })
    }

    /// Effective startup preferences; callers only work with values.
    pub fn preferences(&self) -> Settings {
        self.settings.clone()
    }

    pub(crate) fn synchronize_ssh_profiles(&self, controller: &mut Controller) -> bool {
        let Some(change) = controller.ssh_profile_change.take() else {
            return false;
        };
        let result = self
            .ssh_profiles_path()
            .ok_or_else(|| std::io::Error::other("no user config directory"))
            .and_then(|path| crate::ssh::profiles::change(&path, change));
        match result {
            Ok(profiles) => {
                controller.app.ssh_profiles = profiles;
                controller.open_ssh_hosts();
            }
            Err(error) => {
                self.load_ssh_profiles(controller);
                controller.app.notify(
                    Severity::Error,
                    format!(
                        "Could not save SSH hosts: {}",
                        crate::ui::clean(&error.to_string())
                    ),
                );
            }
        }
        true
    }

    pub(crate) fn load_ssh_profiles(&self, controller: &mut Controller) {
        let Some(path) = self.ssh_profiles_path() else {
            return;
        };
        match crate::ssh::profiles::load(&path) {
            Ok(profiles) => controller.app.ssh_profiles = profiles,
            Err(error) => controller.app.notify(
                Severity::Error,
                format!(
                    "Could not read SSH hosts: {}",
                    crate::ui::clean(&error.to_string())
                ),
            ),
        }
    }

    fn ssh_profiles_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|path| path.with_file_name("ssh-hosts.toml"))
    }

    pub(crate) fn load_ssh_history(&self, controller: &mut Controller) {
        let Some(path) = self.ssh_history_path() else {
            return;
        };
        match History::load(&path) {
            Ok(history) => controller.app.ssh_history = history,
            Err(error) => report_history(controller, "read", &error),
        }
    }

    pub(crate) fn synchronize_ssh_history(&self, controller: &mut Controller) -> bool {
        let Some(endpoint) = controller.ssh_history_update.take() else {
            return false;
        };
        let result = self
            .ssh_history_path()
            .ok_or_else(|| std::io::Error::other("no user config directory"))
            .and_then(|path| History::save_recent(&path, endpoint));
        if let Err(error) = result {
            report_history(controller, "save", &error);
            return true;
        }
        false
    }

    fn ssh_history_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|path| path.with_file_name("ssh-history"))
    }

    /// Persist creation, preference changes and completed compatibility checks together.
    /// Consume each change request once; unrelated input never retries a failed write.
    pub fn synchronize(&mut self, controller: &mut Controller) {
        self.save_requested |= std::mem::take(&mut controller.preferences_changed);
        if !std::mem::take(&mut self.save_requested) {
            return;
        }
        self.settings = controller.preferences.clone();
        let result = match &self.path {
            Some(path) => Store {
                path: path.clone(),
                settings: self.settings.clone(),
            }
            .save(),
            None => Err("no user config directory is available".into()),
        };
        if let Err(error) = result {
            controller.app.notifications.notify(
                format!("Could not save configuration: {error}. Settings remain active but unsaved; check the path and permissions. TFM will try again when configuration changes."),
                controller.app.now,
                Severity::Error,
            );
        }
    }
}

fn report_history(controller: &mut Controller, action: &str, error: &std::io::Error) {
    controller.app.notify(
        Severity::Warning,
        format!(
            "Could not {action} recent SSH hosts: {}",
            crate::ui::clean(&error.to_string())
        ),
    );
}

#[cfg(test)]
mod tests;
