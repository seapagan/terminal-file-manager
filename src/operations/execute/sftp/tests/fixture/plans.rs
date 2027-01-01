use super::*;
use crate::operations::backend::SftpPlan;

pub(in crate::operations::execute::sftp::tests) fn remote_path(raw: &[u8]) -> SftpPath {
    SftpPath::new(
        crate::ssh::endpoint::Endpoint::parse("fixture@host").unwrap(),
        crate::ssh::FilesystemIdentity {
            host_key: russh::keys::ssh_key::Fingerprint::Sha256([9; 32]),
            authentication: crate::ssh::Authentication::Password,
        },
        raw,
    )
    .unwrap()
}

pub(in crate::operations::execute::sftp::tests) fn download(
    remote: &Remote,
    local: &Path,
    names: &[&[u8]],
) -> Plan {
    let mut plan = Plan::mkdir(local.into());
    plan.operation = Operation::Move;
    plan.sftp = Some(SftpPlan {
        source: Some(remote_path(b"/source")),
        destination: None,
        route: SftpRoute::Download,
        options: Options::default(),
    });
    for name in names {
        let path = remote_path(b"/source").child(name).unwrap();
        let attrs = remote.entries.borrow()[path.as_bytes()].clone();
        plan.operands.push(Item::remote(&path, attrs).entry);
    }
    plan
}

pub(in crate::operations::execute::sftp::tests) fn same_endpoint(
    remote: &Remote,
    names: &[&[u8]],
    operation: Operation,
    route: SftpRoute,
) -> Plan {
    let mut plan = download(remote, Path::new("unused"), names);
    let sftp = plan.sftp.as_mut().unwrap();
    sftp.route = route;
    sftp.destination = Some(remote_path(b"/target"));
    plan.destination = None;
    plan.operation = operation;
    plan
}

pub(in crate::operations::execute::sftp::tests) fn upload(
    source: &Path,
    operation: Operation,
) -> Plan {
    let mut plan = Plan::paths(operation, vec![source.into()], Some(source.into())).unwrap();
    plan.destination = None;
    plan.sftp = Some(SftpPlan {
        source: None,
        destination: Some(remote_path(b"/target")),
        route: SftpRoute::Upload,
        options: Options::default(),
    });
    plan
}
