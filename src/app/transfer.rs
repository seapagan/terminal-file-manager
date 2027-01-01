use super::Pane;
use crate::operations::{OperationPath, Options, Plan, SftpPath, SftpRoute};
use std::{io, path::PathBuf};

#[derive(Clone)]
pub(crate) struct TransferTarget {
    pub path: OperationPath,
    pub ssh_prefix: String,
    pub pane: Option<usize>,
}

impl TransferTarget {
    pub fn from_pane(pane: &Pane, id: usize) -> io::Result<Self> {
        let (path, ssh_prefix) = if let Some(path) = pane.native_path() {
            (OperationPath::Local(path.clone()), String::new())
        } else {
            let (endpoint, identity, raw) = pane.sftp_operation_location()?;
            (
                OperationPath::Sftp(SftpPath::new(endpoint.clone(), identity.clone(), raw)?),
                crate::path_copy::sftp_url(b"", endpoint),
            )
        };
        Ok(Self {
            path,
            ssh_prefix,
            pane: Some(id),
        })
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.path, OperationPath::Sftp(_))
    }

    pub fn local(path: PathBuf) -> Self {
        Self {
            path: OperationPath::Local(path),
            ssh_prefix: String::new(),
            pane: None,
        }
    }
}

pub(crate) struct TransferForm {
    pub source: TransferTarget,
    pub destinations: Vec<TransferTarget>,
    pub selected: usize,
    pub stream: bool,
    pub copy_data: bool,
}

impl TransferForm {
    pub fn target(&self) -> &TransferTarget {
        &self.destinations[self.selected]
    }

    pub fn route(&self) -> Option<SftpRoute> {
        match (&self.source.path, &self.target().path) {
            (OperationPath::Local(_), OperationPath::Sftp(_)) => Some(SftpRoute::Upload),
            (OperationPath::Sftp(_), OperationPath::Local(_)) => Some(SftpRoute::Download),
            (OperationPath::Sftp(source), OperationPath::Sftp(target))
                if source.same_endpoint(target) =>
            {
                Some(if self.stream {
                    SftpRoute::SameEndpointStream
                } else {
                    SftpRoute::SameEndpoint
                })
            }
            (OperationPath::Sftp(_), OperationPath::Sftp(_)) => Some(SftpRoute::Relay),
            _ => None,
        }
    }

    pub fn same_endpoint(&self) -> bool {
        matches!(
            self.route(),
            Some(SftpRoute::SameEndpoint | SftpRoute::SameEndpointStream)
        )
    }

    pub fn requires_route_approval(&self) -> bool {
        matches!(
            self.route(),
            Some(SftpRoute::SameEndpoint | SftpRoute::SameEndpointStream | SftpRoute::Relay)
        )
    }

    pub fn unavailable(&self, plan: &Plan, options: Options) -> Option<&'static str> {
        if let (OperationPath::Sftp(source), OperationPath::Sftp(target)) =
            (&self.source.path, &self.target().path)
            && let Some(message) = source.relay_unavailable(target)
        {
            return Some(message);
        }
        self.route()
            .and_then(|route| plan.sftp_route_unavailable(route, options, self.copy_data))
    }

    pub fn request(
        &self,
        plan: Plan,
        destination: OperationPath,
        options: Options,
    ) -> TransferRequest {
        let target = self.target();
        TransferRequest {
            source: self.source.pane.expect("transfer source pane"),
            source_path: self.source.path.clone(),
            destination_pane: (destination == target.path)
                .then_some(target.pane)
                .flatten(),
            destination,
            route: self.route().expect("approved SFTP route"),
            plan,
            options,
        }
    }
}

pub(crate) struct TransferRequest {
    pub source: usize,
    pub source_path: OperationPath,
    pub destination: OperationPath,
    pub destination_pane: Option<usize>,
    pub route: SftpRoute,
    pub plan: Plan,
    pub options: Options,
}

#[derive(Default)]
pub(crate) struct TransferState {
    pub form: Option<TransferForm>,
    pub request: Option<TransferRequest>,
    pub copy_data: bool,
}
