use super::{Entry, Field, Role, Row, Search, prose, result_row};

pub(super) fn rows(search: &Search<Entry>, width: u16) -> Vec<Row<Field>> {
    let mut rows = Vec::new();
    let mut current = None;
    for (index, (entry, label)) in search.matches().enumerate() {
        if current != Some(entry.section) {
            rows.push(
                Row::styled(entry.section.title(), Role::Muted)
                    .single_line()
                    .wrap(width)
                    .pop()
                    .expect("one heading"),
            );
            current = Some(entry.section);
        }
        rows.push(result_row(
            &format!("  {label}"),
            index,
            search.selected,
            width,
        ));
    }
    if rows.is_empty() {
        return prose("No matching SSH hosts.", Role::Muted, width);
    }
    rows
}
