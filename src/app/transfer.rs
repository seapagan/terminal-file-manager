use super::Pane;
use crate::operations::{Operation, OperationPath, Options, SftpPath};
use std::{ffi::OsString, io, path::PathBuf};

#[derive(Clone)]
pub(crate) struct TransferTarget {
    pub path: OperationPath,
    pub label: String,
    pub pane: Option<usize>,
}

impl TransferTarget {
    pub fn from_pane(pane: &Pane, id: usize) -> io::Result<Self> {
        let (path, label) = if let Some(path) = pane.native_path() {
            (OperationPath::Local(path.clone()), "Local".into())
        } else {
            let (endpoint, identity, raw) = pane.sftp_operation_location()?;
            (
                OperationPath::Sftp(SftpPath::new(endpoint.clone(), identity.clone(), raw)?),
                format!("SSH {endpoint}"),
            )
        };
        Ok(Self {
            path,
            label,
            pane: Some(id),
        })
    }

    pub fn is_remote(&self) -> bool {
        matches!(self.path, OperationPath::Sftp(_))
    }

    pub fn local(path: PathBuf) -> Self {
        Self {
            path: OperationPath::Local(path),
            label: "Local".into(),
            pane: None,
        }
    }
}

pub(crate) struct TransferForm {
    pub source: TransferTarget,
    pub destinations: Vec<TransferTarget>,
    pub selected: usize,
}

impl TransferForm {
    pub fn target(&self) -> &TransferTarget {
        &self.destinations[self.selected]
    }

    pub fn unavailable(&self) -> Option<&'static str> {
        (self.source.is_remote() && self.target().is_remote())
            .then_some("SSH-to-SSH transfers are unavailable")
    }
}

pub(crate) struct TransferRequest {
    pub source: usize,
    pub destination: OperationPath,
    pub destination_pane: Option<usize>,
    pub operation: Operation,
    pub options: Options,
    pub incoming_name: Option<OsString>,
}

#[derive(Default)]
pub(crate) struct TransferState {
    pub form: Option<TransferForm>,
    pub request: Option<TransferRequest>,
}
