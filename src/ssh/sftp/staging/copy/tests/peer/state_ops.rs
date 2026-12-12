use super::*;
use russh_sftp::extensions::{FsyncExtension, LimitsExtension};

impl State {
    pub(super) fn record_stat(&mut self, path: &SftpString) -> bool {
        self.stats.push(path.clone());
        self.stat_fault.is_some_and(|(name, count)| {
            path.as_bytes() == name
                && self
                    .stats
                    .iter()
                    .filter(|seen| seen.as_bytes() == name)
                    .count()
                    == count
        })
    }

    pub(super) fn cancel_at(&mut self, boundary: Boundary) {
        if self
            .cancel_after
            .as_ref()
            .is_some_and(|(expected, _)| *expected == boundary)
        {
            self.cancel_after.take().unwrap().1.send(()).unwrap();
        }
    }

    pub(super) fn stage_lookup(&mut self, id: u32) -> Result<Attrs, wire::StatusReply> {
        self.cancel_at(Boundary::StageLookup);
        if matches!(self.fault, Fault::StageLookupDenied) {
            return Err(StatusCode::PermissionDenied.into());
        }
        let mut attrs = self.attributes(id, false);
        if matches!(self.fault, Fault::StageChanged) {
            attrs.attrs.mtime = Some(8);
        }
        Ok(attrs)
    }

    pub(super) fn read_payload(
        &self,
        id: u32,
        handle: &SftpHandle,
        offset: usize,
        len: u32,
    ) -> Result<Data, wire::StatusReply> {
        let source = handle.as_bytes() == SOURCE_HANDLE;
        match (source, self.fault) {
            (true, Fault::ReadDenied | Fault::SourceRereadDenied)
            | (false, Fault::StageRereadDenied) => return Err(StatusCode::PermissionDenied.into()),
            (true, Fault::EmptyRead) => {
                return Ok(Data {
                    id,
                    data: Vec::new(),
                });
            }
            (true, Fault::OversizedRead) => {
                return Ok(Data {
                    id,
                    data: vec![0; len as usize + 1],
                });
            }
            _ => {}
        }
        let bytes = if source {
            if matches!(self.fault, Fault::Truncated) {
                &CONTENT[..3]
            } else {
                CONTENT
            }
        } else {
            assert_eq!(handle.as_bytes(), self.stage_handle);
            &self.bytes
        };
        if offset >= bytes.len() {
            return Err(StatusCode::Eof.into());
        }
        let end = bytes.len().min(offset + (len as usize).min(3));
        Ok(Data {
            id,
            data: bytes[offset..end].to_vec(),
        })
    }

    pub(super) fn limits(&self, id: u32, data: &[u8]) -> Result<Packet, wire::StatusReply> {
        assert!(data.is_empty());
        if matches!(self.fault, Fault::LimitsDenied) {
            return Err(StatusCode::PermissionDenied.into());
        }
        let data = ser::to_bytes(&LimitsExtension {
            max_packet_len: self.packet_limit.unwrap(),
            max_read_len: self.read_limit,
            max_write_len: self.write_limit,
            max_open_handles: 2,
        })
        .unwrap()
        .to_vec();
        Ok(ExtendedReply { id, data }.into())
    }

    pub(super) fn sync(&mut self, id: u32, data: Vec<u8>) -> Result<Packet, wire::StatusReply> {
        let request = de::from_bytes::<FsyncExtension>(&mut data.into()).unwrap();
        assert_eq!(request.handle.as_bytes(), self.stage_handle);
        self.syncs += 1;
        match self.fault {
            Fault::SyncDenied => Err(StatusCode::PermissionDenied.into()),
            Fault::SyncLost => Err(StatusCode::ConnectionLost.into()),
            _ => Ok(ok(id).into()),
        }
    }

    pub(super) fn attributes(&self, id: u32, source: bool) -> Attrs {
        let mut attrs = if source {
            source_attrs(self.size)
        } else {
            let mut attrs = self.metadata.clone();
            attrs.size = Some(self.bytes.len() as u64);
            attrs
        };
        if source && self.modified {
            attrs.mtime = Some(8);
        }
        Attrs { id, attrs }
    }

    pub(super) fn apply_copy(&mut self, length: u64) {
        let take = (length as usize).min(CONTENT.len());
        let take = if matches!(self.fault, Fault::ShortCopy) {
            take - 1
        } else {
            take
        };
        self.bytes.extend(&CONTENT[..take]);
        if matches!(self.fault, Fault::Corrupt) {
            self.bytes[0] ^= 1;
        }
        if matches!(self.fault, Fault::Changed) {
            self.modified = true;
        }
    }
}
