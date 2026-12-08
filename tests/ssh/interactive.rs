use russh::{
    MethodKind,
    server::{Auth, Response},
};

pub(super) struct Login {
    key_required: bool,
    key_accepted: bool,
    round: u8,
}

impl Login {
    pub(super) fn new(key_required: bool) -> Self {
        Self {
            key_required,
            key_accepted: false,
            round: 0,
        }
    }

    pub(super) fn methods(&self) -> &'static [MethodKind] {
        if self.key_required {
            &[MethodKind::PublicKey]
        } else {
            &[MethodKind::KeyboardInteractive]
        }
    }

    pub(super) fn accept_key(&mut self) -> Auth {
        if !self.key_required {
            return Auth::reject();
        }
        self.key_accepted = true;
        Auth::Reject {
            proceed_with_methods: Some([MethodKind::KeyboardInteractive].as_slice().into()),
            partial_success: true,
        }
    }

    pub(super) fn respond(&mut self, response: Option<Response<'_>>) -> Auth {
        if self.key_required && !self.key_accepted {
            return Auth::reject();
        }
        let answers =
            response.map(|response| response.map(|answer| answer.to_vec()).collect::<Vec<_>>());
        let next = match (self.round, answers.as_deref()) {
            (0, None) => prompt(
                "First challenge",
                [("Account label", true), ("Secret code", false)],
            ),
            (1, Some(response)) if equal(response, &[b"office", b"secret?123"]) => {
                prompt("Second challenge", [("One-time code", false)])
            }
            (2, Some(response)) if equal(response, &[b"987654"]) => Auth::Accept,
            _ => Auth::reject(),
        };
        self.round += 1;
        next
    }
}

fn equal(response: &[Vec<u8>], expected: &[&[u8]]) -> bool {
    response
        .iter()
        .map(Vec::as_slice)
        .eq(expected.iter().copied())
}

fn prompt<const N: usize>(name: &'static str, prompts: [(&'static str, bool); N]) -> Auth {
    Auth::Partial {
        name: name.into(),
        instructions: "Verify the requested factors.".into(),
        prompts: prompts
            .into_iter()
            .map(|(prompt, echo)| (prompt.into(), echo))
            .collect(),
    }
}
