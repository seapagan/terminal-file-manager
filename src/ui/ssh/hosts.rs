use super::{Entry, Field, Role, Row, Search, prose, result_row};

pub(super) fn rows(search: &Search<Entry>, width: u16) -> Vec<Row<Field>> {
    let mut rows = Vec::new();
    let mut current = None;
    for (index, (entry, label)) in search.matches().enumerate() {
        if current != Some(entry.section) {
            rows.push(
                Row::styled(entry.section.title(), Role::SectionHeader)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::dialog::{Host, hosts::Section};

    #[test]
    fn host_section_titles_share_the_help_style_and_are_not_focus_targets() {
        let search = Search::new(
            vec![Entry {
                host: Host::OpenSsh("build".into()),
                section: Section::OpenSsh,
            }],
            Entry::label,
        );
        let rendered = rows(&search, 60);
        assert_eq!(rendered[0].text, "OpenSSH configuration");
        assert!(matches!(rendered[0].role, Role::SectionHeader));
        assert_eq!(rendered[0].field, None);
        assert_eq!(rendered[1].field, Some(Field::Result(0)));
    }
}
