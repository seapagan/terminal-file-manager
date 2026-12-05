use crate::ssh::capabilities::{Capabilities, Evidence, Exec, Protocol, Zoxide};

use super::{Field, Role, Row, prose};

pub(super) fn rows(facts: &Capabilities, width: u16) -> Vec<Row<Field>> {
    let mut rows = capacity_row(facts.capacity, width);
    rows.extend(section("SFTP capabilities", width));
    match facts.sftp {
        None => rows.extend(prose("Checking advertised support…", Role::Muted, width)),
        Some(Err(())) if facts.capacity == Evidence::Usable(1) => {
            rows.extend(prose("Capability details unverified", Role::Muted, width))
        }
        Some(Err(())) => rows.extend(prose(
            "Capability details unavailable",
            Role::Disabled,
            width,
        )),
        Some(Ok(protocol)) => rows.extend(sftp_rows(protocol, width)),
    }
    rows.extend(section("Remote tools", width));
    let (label, status, role) = if facts.capacity == Evidence::Usable(1) {
        ("Remote exec", "unverified (one session slot)", Role::Muted)
    } else {
        tool_status(facts.exec.as_ref())
    };
    rows.extend(detail(label, status, role, 13, width));
    rows.extend(detail(
        "Trash",
        trash_status(facts.exec.as_ref()),
        Role::Label,
        13,
        width,
    ));
    rows
}

fn capacity_row(evidence: Evidence, width: u16) -> Vec<Row<Field>> {
    let (text, role) = match evidence {
        Evidence::Pending => return Vec::new(),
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

fn tool_status(exec: Option<&Exec>) -> (&'static str, &'static str, Role) {
    match exec {
        None => ("Remote exec", "checking…", Role::Muted),
        Some(Exec::Restricted) => ("Remote exec", "restricted", Role::Warning),
        Some(Exec::Unavailable) => ("Remote exec", "unavailable", Role::Disabled),
        Some(Exec::Checked(tools)) => match tools.zoxide {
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

fn trash_status(exec: Option<&Exec>) -> &'static str {
    match exec {
        Some(Exec::Checked(tools)) if tools.trash_put || tools.gio => "candidate found, unverified",
        Some(Exec::Checked(_)) => "no known tool, unverified",
        _ => "unverified",
    }
}
