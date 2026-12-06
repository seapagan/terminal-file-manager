use super::*;
use russh_sftp::{
    extensions::{LIMITS, LimitsExtension},
    protocol::{Data, ExtendedReply, OpenFlags, Packet, Version},
    ser,
};

pub(super) struct Directory {
    pub(super) events: UnboundedSender<Event>,
    pub(super) files: Option<Vec<File>>,
    pub(super) ssh: server::Handle,
    pub(super) channel: ChannelId,
    pub(super) list_gates: ListingGates,
    pub(super) metadata_gate: Option<oneshot::Receiver<()>>,
    pub(super) metadata_requests: Option<UnboundedSender<SftpString>>,
    pub(super) announced_listing: bool,
    pub(super) listing_path: Option<SftpString>,
    pub(super) listing_trace: Option<ListingTrace>,
    pub(super) listing_marker: Option<&'static str>,
    pub(super) extensions: bool,
    pub(super) stated_directory: bool,
    pub(super) ignore: Option<std::sync::Arc<ignore::Files>>,
}

impl Directory {
    fn home_files(&self) -> Vec<File> {
        let mut files = fixture_files();
        files.extend(self.listing_marker.map(File::dummy));
        files
    }

    fn trace_listing(&self, status: ListingStatus) {
        if let (Some((connection, trace)), Some(path)) = (&self.listing_trace, &self.listing_path) {
            let _ = trace.send(ListingEvent {
                connection,
                channel: self.channel,
                path: path.clone(),
                status,
            });
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        self.trace_listing(ListingStatus::SubsystemEnded);
        if self.announced_listing {
            let _ = self.events.send(Event::SubsystemEnded);
        }
    }
}

impl sftp::Handler for Directory {
    type Error = sftp::StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(
        &mut self,
        _: u32,
        _: std::collections::HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        if self.extensions {
            version.extensions.extend([
                ("copy-data".into(), "1".into()),
                ("posix-rename@openssh.com".into(), "1".into()),
                ("hardlink@openssh.com".into(), "99".into()),
                (LIMITS.into(), "1".into()),
            ]);
        }
        Ok(version)
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        assert!(self.extensions);
        assert_eq!(request, LIMITS);
        assert!(data.is_empty());
        let limits = LimitsExtension {
            max_packet_len: 262_144,
            max_read_len: 32_768,
            max_write_len: 32_768,
            max_open_handles: 8,
        };
        Ok(ExtendedReply {
            id,
            data: ser::to_bytes(&limits).unwrap().to_vec(),
        }
        .into())
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        self.announced_listing = true;
        let resolved = match self
            .ignore
            .as_ref()
            .and_then(|files| files.realpath(path.as_bytes()))
        {
            Some(path) => path.into(),
            None => match path.as_bytes() {
                b"." => HOME.into(),
                path if listed_attributes(path).is_some() => "/canonical-metadata-marker".into(),
                _ => path,
            },
        };
        Ok(Name {
            id,
            files: vec![File::dummy(resolved)],
        })
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        if let Some(requests) = &self.metadata_requests {
            requests.send(path.clone()).unwrap();
        }
        if let Some(attrs) = listed_attributes(path.as_bytes()) {
            if let Some(gate) = self.metadata_gate.take() {
                self.events.send(Event::MetadataBlocked).unwrap();
                gate.await.map_err(|_| StatusCode::Failure)?;
            }
            return Ok(Attrs { id, attrs });
        }
        self.ignore
            .as_ref()
            .and_then(|files| files.lstat(id, path.as_bytes()))
            .unwrap_or(Err(StatusCode::NoSuchFile))
            .map_err(Into::into)
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        assert_eq!(flags.bits(), OpenFlags::READ.bits());
        let files = self.ignore.as_ref().ok_or(StatusCode::NoSuchFile)?;
        Ok(Handle {
            id,
            handle: files.open(path).await?,
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let files = self.ignore.as_ref().ok_or(StatusCode::NoSuchFile)?;
        Ok(Data {
            id,
            data: files.read(&handle, offset, len)?,
        })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        if path.as_bytes() == b"." {
            return Ok(Attrs {
                id,
                attrs: FileAttributes {
                    uid: Some(42),
                    gid: Some(43),
                    permissions: Some(0o040755),
                    ..FileAttributes::default()
                },
            });
        }
        if let Some(attrs) = self
            .ignore
            .as_ref()
            .and_then(|files| files.stat(id, path.as_bytes()))
        {
            return attrs.map_err(Into::into);
        }
        if path.as_bytes().ends_with(b"/.git") || self.ignore.is_some() {
            return Err(StatusCode::NoSuchFile.into());
        }
        self.announced_listing = true;
        self.events.send(Event::TargetStat(path.clone())).unwrap();
        let permissions = match path.as_bytes() {
            b"/directory-link-\xff" => {
                self.stated_directory = true;
                Some(0o040755)
            }
            b"/file-link" | b"/home/user-\xff/entry-\xfe" => Some(0o100644),
            b"/unknown" => None,
            b"/inaccessible-link" => return Err(StatusCode::PermissionDenied.into()),
            _ => return Err(StatusCode::NoSuchFile.into()),
        };
        Ok(Attrs {
            id,
            attrs: FileAttributes {
                permissions,
                ..Default::default()
            },
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        self.announced_listing = true;
        self.listing_path = Some(path.clone());
        self.trace_listing(ListingStatus::Opened);
        if let Some(gate) = self.list_gates.next(self.channel) {
            self.events.send(Event::ListingBlocked).unwrap();
            gate.await.map_err(|_| StatusCode::Failure)?;
        }
        self.files = Some(match path.as_bytes() {
            HOME => self.home_files(),
            b"/" => vec![File::new(
                "root-marker",
                FileAttributes {
                    permissions: Some(0o100644),
                    ..Default::default()
                },
            )],
            b"/directory-link-\xff" => {
                assert!(
                    self.stated_directory,
                    "STAT and OPENDIR must share a channel"
                );
                fixture_files()
            }
            b"/empty-\xfe" => vec![File::dummy("."), File::dummy("..")],
            b"/denied" => {
                return Err(StatusCode::PermissionDenied.with_message("directory is restricted"));
            }
            b"/prefixed" => {
                return Err(StatusCode::PermissionDenied
                    .with_message("Permission denied: directory is restricted"));
            }
            b"/lost" => {
                self.ssh
                    .disconnect(
                        Disconnect::ByApplication,
                        "fixture closed SSH".into(),
                        String::new(),
                    )
                    .await
                    .unwrap();
                return Err(StatusCode::Failure.into());
            }
            _ => return Err(StatusCode::NoSuchFile.into()),
        });
        Ok(Handle {
            id,
            handle: HANDLE.to_vec().into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        assert_eq!(handle.as_bytes(), HANDLE);
        let files = self.files.take().ok_or(StatusCode::Eof)?;
        Ok(Name { id, files })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        if handle.as_bytes() == HANDLE {
            self.trace_listing(ListingStatus::HandleClosed);
            self.events.send(Event::HandleClosed).unwrap();
        } else {
            assert!(self.ignore.is_some(), "unknown SFTP handle");
        }
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}

fn listed_attributes(path: &[u8]) -> Option<FileAttributes> {
    let name = path.strip_prefix(HOME)?.strip_prefix(b"/")?;
    fixture_files()
        .into_iter()
        .find(|file| file.filename.as_bytes() == name)
        .map(|file| file.attrs)
}
