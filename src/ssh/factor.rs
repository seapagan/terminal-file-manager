use std::io;

use russh::{MethodKind, MethodSet, client::AuthResult};

use super::{Authentication, rejected_credentials};

pub(crate) struct Factor {
    identity: Authentication,
    remaining: Option<MethodSet>,
}

impl Factor {
    pub(super) fn accepted(identity: Authentication, result: AuthResult) -> Option<Self> {
        let remaining = match result {
            AuthResult::Success => None,
            AuthResult::Failure {
                partial_success: true,
                remaining_methods,
            } => Some(remaining_methods),
            AuthResult::Failure { .. } => return None,
        };
        Some(Self {
            identity,
            remaining,
        })
    }

    pub(crate) fn interactive_identity(&self) -> Option<Authentication> {
        let methods = self.remaining.as_ref()?;
        if !methods.contains(&MethodKind::KeyboardInteractive) {
            return None;
        }
        match self.identity {
            Authentication::Key(key) => Some(Authentication::KeyMfa(key)),
            Authentication::Password => Some(Authentication::PasswordMfa),
            _ => unreachable!("interactive identity follows a first factor"),
        }
    }

    pub(crate) fn complete(self) -> io::Result<Authentication> {
        self.remaining
            .is_none()
            .then_some(self.identity)
            .ok_or_else(rejected_credentials)
    }
}
