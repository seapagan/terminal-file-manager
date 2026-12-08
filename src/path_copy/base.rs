//! Frozen session base and independently validated capture actions.
use super::{Directory, paths};
use crate::{
    app::{App, NavigationTarget, Pane},
    workflow::Choice,
};
use std::path::Path;

pub(super) struct Bases {
    selected: NavigationTarget,
    current: NavigationTarget,
    opposite: Result<Reference, String>,
}

struct Reference {
    pane: usize,
    context: u64,
    directory: Option<Directory>,
    path: NavigationTarget,
}

const INVALID_OTHER: &str = "Other base requires a valid directory in logical two-pane mode";

impl Bases {
    pub(super) fn capture(app: &App) -> Self {
        let pane = &app.panes[app.active];
        Self {
            selected: pane.sftp_relative_base().map_or_else(
                || NavigationTarget::Native(app.relative_path_base.clone()),
                |path| NavigationTarget::Sftp(path.clone()),
            ),
            current: NavigationTarget::directory(pane),
            opposite: Reference::capture(app, pane),
        }
    }

    pub(super) fn choices(&self) -> [Choice; 2] {
        let mut other =
            Choice::new("opposite-base", 'S', ["Other base", "Other base", "Other"]).completes();
        if let Err(reason) = &self.opposite {
            other.disabled = Some(reason.clone());
        }
        [
            Choice::new("current-base", 's', ["Set base", "Set base", "Set"]).completes(),
            other,
        ]
    }

    pub(super) fn copy_base(&self) -> Result<&NavigationTarget, String> {
        match (&self.current, &self.selected) {
            (NavigationTarget::Native(current), NavigationTarget::Native(selected)) => {
                paths::relative(current, selected)?;
            }
            (NavigationTarget::Sftp(current), NavigationTarget::Sftp(selected)) => {
                paths::relative_sftp(current.as_bytes(), selected.as_bytes())?;
            }
            _ => return Err("Relative paths require a base in the same filesystem".into()),
        }
        Ok(&self.selected)
    }

    pub(super) fn validate_native(
        &self,
        id: &str,
        inspect: &mut impl FnMut(&Path) -> crate::fs::Entry,
    ) -> Result<(), String> {
        if id == "opposite-base" {
            self.opposite
                .as_ref()
                .map_err(Clone::clone)?
                .directory
                .as_ref()
                .ok_or(INVALID_OTHER)?
                .validate(inspect)?;
        }
        Ok(())
    }

    pub(super) fn select(&self, id: &str, app: &App) -> Result<NavigationTarget, String> {
        match id {
            "current-base" => Ok(self.current.clone()),
            "opposite-base" => self.opposite.as_ref().map_err(Clone::clone)?.validate(app),
            _ => Err("Unknown relative-base action".into()),
        }
    }
}

impl Reference {
    fn capture(app: &App, active: &Pane) -> Result<Self, String> {
        let id = 1 - app.active;
        let pane = &app.panes[id];
        if !app.dual || !available(pane) {
            return Err(INVALID_OTHER.into());
        }
        let directory = if active.is_remote() {
            if !pane.is_remote() {
                return Err("Other base requires an SSH directory in the other pane".into());
            }
            if !active.shares_sftp_context(pane) {
                return Err("Other base requires the same SSH account, host key and authentication identity".into());
            }
            None
        } else {
            if !pane.native_path().is_some_and(|path| path.is_absolute()) {
                return Err(INVALID_OTHER.into());
            }
            Some(Directory::capture(pane)?)
        };
        Ok(Self {
            pane: id,
            context: pane.context,
            directory,
            path: NavigationTarget::directory(pane),
        })
    }

    fn validate(&self, app: &App) -> Result<NavigationTarget, String> {
        let pane = &app.panes[self.pane];
        if !app.dual
            || !self.path.matches_directory(pane)
            || pane.context != self.context
            || !available(pane)
        {
            return Err("Other pane reference changed; start again".into());
        }
        Ok(self.path.clone())
    }
}

fn available(pane: &Pane) -> bool {
    pane.pending.is_none() && pane.error.is_none() && (!pane.is_remote() || !pane.listing)
}
