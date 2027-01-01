use crate::ssh::capabilities::{Capabilities, Check, Evidence, Exec, Protocol, Zoxide};

use super::{Field, Role, Row, prose};

pub(super) fn rows(facts: &Capabilities, width: u16) -> Vec<Row<Field>> {
    let mut rows = capacity_row(facts.capacity, facts.usable_slots, width);
    rows.extend(section("SFTP capabilities", width));
    match facts.sftp {
        Check::Pending => rows.extend(prose("Checking advertised support…", Role::Muted, width)),
        Check::Skipped => rows.extend(prose(
            "Capability details unverified (one usable session slot)",
            Role::Muted,
            width,
        )),
        Check::Unavailable => rows.extend(prose(
            "Capability details unavailable",
            Role::Disabled,
            width,
        )),
        Check::Complete(protocol) => rows.extend(sftp_rows(protocol, width)),
    }
    rows.extend(section("Remote tools", width));
    let (label, status, role) = tool_status(&facts.exec);
    rows.extend(detail(label, status, role, 13, width));
    rows.extend(detail(
        "Trash",
        trash_status(&facts.exec),
        Role::Label,
        13,
        width,
    ));
    rows.extend(prose(
        "Trash is checked for the selected paths before approval.",
        Role::Muted,
        width,
    ));
    rows
}

fn capacity_row(evidence: Evidence, usable: usize, width: u16) -> Vec<Row<Field>> {
    let (text, role) = match evidence {
        Evidence::Pending => return Vec::new(),
        Evidence::Usable(measured) if measured != usable => (
            format!("SSH session slots: {measured} measured, {usable} usable"),
            Role::Warning,
        ),
        Evidence::Usable(4) => ("SSH session slots: 4".into(), Role::Value),
        Evidence::Usable(slots) => (format!("SSH session slots: {slots} (reduced)"), Role::Label),
        Evidence::Inconclusive => (
            "SSH session capacity check inconclusive".into(),
            Role::Muted,
        ),
    };
    prose(&text, role, width)
}

pub(super) fn section(title: &str, width: u16) -> Vec<Row<Field>> {
    let mut rows = vec![Row::plain("")];
    rows.extend(prose(title, Role::SectionHeader, width));
    rows
}

fn sftp_rows(protocol: Protocol, width: u16) -> Vec<Row<Field>> {
    let mut status = format!("SFTP v{}", protocol.version);
    if protocol.version == 3 {
        status.push_str(" · Offset reads");
    }
    if let Some(limit) = protocol.read_limit {
        status.push_str(&format!(" (server limit {limit} B/request)"));
    }
    let mut rows = prose(&status, Role::Value, width);
    let extensions = selected([
        (protocol.copy, "copy"),
        (protocol.atomic_replace, "replace"),
        (protocol.hardlink, "hardlink"),
        (protocol.fsync, "fsync"),
        (protocol.statvfs, "space"),
    ]);
    rows.extend(detail(
        "Advertised extensions",
        &extensions,
        Role::Value,
        30,
        width,
    ));
    let attributes = protocol.metadata.map(|metadata| {
        selected([
            (metadata.size, "size"),
            (metadata.ownership, "owner"),
            (metadata.mode, "mode"),
            (metadata.times, "times"),
        ])
    });
    let role = if attributes.is_some() {
        Role::Value
    } else {
        Role::Muted
    };
    rows.extend(detail(
        "Initial directory attributes",
        attributes.as_deref().unwrap_or("unknown"),
        role,
        30,
        width,
    ));
    rows
}

fn detail(label: &str, value: &str, role: Role, alignment: u16, width: u16) -> Vec<Row<Field>> {
    let mut row = Row::key_value(label, value).label_width(alignment);
    row.role = role;
    if row.width() <= usize::from(width) {
        vec![row]
    } else {
        prose(&format!("{label}: {value}"), role, width)
    }
}

fn selected<const N: usize>(fields: [(bool, &str); N]) -> String {
    let values: Vec<_> = fields
        .into_iter()
        .filter_map(|(yes, label)| yes.then_some(label))
        .collect();
    if values.is_empty() {
        "none".into()
    } else {
        values.join(", ")
    }
}

fn tool_status(exec: &Check<Exec>) -> (&'static str, &'static str, Role) {
    match exec {
        Check::Pending => ("Remote exec", "checking…", Role::Muted),
        Check::Skipped => (
            "Remote exec",
            "unverified (one usable session slot)",
            Role::Muted,
        ),
        Check::Unavailable | Check::Complete(Exec::Unavailable) => {
            ("Remote exec", "unavailable", Role::Disabled)
        }
        Check::Complete(Exec::Restricted) => ("Remote exec", "restricted", Role::Warning),
        Check::Complete(Exec::Checked(tools)) => match tools.zoxide {
            Zoxide::Runs(_) => ("zoxide", "available", Role::Status),
            Zoxide::NotFound => ("zoxide", "not found", Role::Disabled),
            Zoxide::Failed => (
                "zoxide",
                "unavailable (version probe failed)",
                Role::Disabled,
            ),
        },
    }
}

fn trash_status(exec: &Check<Exec>) -> &'static str {
    match exec {
        Check::Complete(Exec::Checked(tools)) if tools.trash_put || tools.gio => {
            "candidate found, unverified"
        }
        Check::Complete(Exec::Checked(_)) => "no known tool, unverified",
        _ => "unverified",
    }
}
