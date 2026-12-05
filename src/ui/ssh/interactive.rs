use super::{Action, ActionGroup, Dialog, Field, Intent, KeyCode, Role, Row, labelled_row, prose};
use crate::{
    ssh::dialog::secret_text,
    ui::{clean, text::wrap_value},
};

pub(super) fn actions(dialog: &Dialog, cancel: &Action<Intent>) -> Option<ActionGroup> {
    dialog.round.as_ref()?;
    let selection = match dialog.focus {
        Field::Button(index) => Some(index),
        _ => None,
    };
    Some((
        "SSH authentication challenge",
        vec![
            Action::custom("Continue", Intent::Answer, KeyCode::Enter),
            cancel.clone(),
        ],
        selection,
    ))
}

pub(super) fn rows(dialog: &Dialog, width: u16) -> Option<Vec<Row<Field>>> {
    let round = dialog.round.as_ref()?;
    let mut rows = prose(&clean(&round.endpoint), Role::Key, width);
    for text in [&round.name, &round.instructions] {
        if !text.is_empty() {
            rows.extend(server_text(text, width));
        }
    }
    for (index, (prompt, answer)) in round.prompts.iter().zip(&round.answers).enumerate() {
        rows.extend(server_text(&prompt.prompt, width));
        let value = secret_text(answer);
        let display = if prompt.echo {
            clean(value)
        } else {
            "*".repeat(value.chars().count())
        };
        let field = Field::Answer(index);
        rows.extend(
            labelled_row(dialog.focus == field, width, field, "Answer", &display).wrap(width),
        );
    }
    Some(rows)
}

fn server_text(text: &str, width: u16) -> impl Iterator<Item = Row<Field>> {
    text.lines()
        .flat_map(move |line| wrap_value(&clean(line), usize::from(width)))
        .map(|line| Row::styled(line, Role::Value))
}
