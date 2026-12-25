use super::{Arc, io, unavailable, under};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Mount {
    pub(super) id: u64,
    pub(super) root: Vec<u8>,
    pub(super) point: Vec<u8>,
    record: Vec<u8>,
}

pub(super) struct Mounts(Vec<Arc<Mount>>);

impl Mounts {
    pub(super) fn parse(bytes: &[u8]) -> io::Result<Self> {
        if !bytes.ends_with(b"\n") {
            return Err(malformed());
        }
        let mounts = bytes[..bytes.len() - 1]
            .split(|&byte| byte == b'\n')
            .map(|line| Mount::parse(line).map(Arc::new))
            .collect::<io::Result<_>>()?;
        Ok(Self(mounts))
    }

    pub(super) fn at(&self, path: &[u8]) -> io::Result<&Arc<Mount>> {
        let mut deepest = None;
        let mut ambiguous = false;
        for mount in self.0.iter().filter(|mount| under(path, &mount.point)) {
            match deepest.map(|prior: &Arc<Mount>| prior.point.len().cmp(&mount.point.len())) {
                None | Some(std::cmp::Ordering::Less) => {
                    deepest = Some(mount);
                    ambiguous = false;
                }
                Some(std::cmp::Ordering::Equal) => ambiguous = true,
                Some(std::cmp::Ordering::Greater) => {}
            }
        }
        deepest
            .filter(|_| !ambiguous)
            .ok_or_else(|| unavailable("Remote Trash mount is absent or ambiguous"))
    }

    pub(super) fn contains_mount(&self, path: &[u8], descendants: bool) -> bool {
        self.0
            .iter()
            .any(|mount| mount.point == path || descendants && under(&mount.point, path))
    }
}

impl Mount {
    fn parse(line: &[u8]) -> io::Result<Self> {
        let fields: Vec<_> = line.split(|&byte| byte == b' ').collect();
        let separator = fields
            .iter()
            .position(|&field| field == b"-")
            .ok_or_else(malformed)?;
        if separator < 6
            || fields.len() != separator + 4
            || fields.iter().any(|field| field.is_empty())
        {
            return Err(malformed());
        }
        let id = str::from_utf8(fields[0])
            .ok()
            .and_then(|field| field.parse().ok())
            .ok_or_else(malformed)?;
        let root = decode(fields[3])?;
        let point = decode(fields[4])?;
        if !root.starts_with(b"/") || !point.starts_with(b"/") {
            return Err(malformed());
        }
        Ok(Self {
            id,
            root,
            point,
            record: line.into(),
        })
    }
}

fn decode(field: &[u8]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&first, tail)) = rest.split_first() {
        if first != b'\\' {
            bytes.push(first);
            rest = tail;
            continue;
        }
        let (escaped, remainder) = tail.split_at_checked(3).ok_or_else(malformed)?;
        bytes.push(match escaped {
            b"040" => b' ',
            b"011" => b'\t',
            b"012" => b'\n',
            b"134" => b'\\',
            _ => return Err(malformed()),
        });
        rest = remainder;
    }
    Ok(bytes)
}

fn malformed() -> io::Error {
    unavailable("Malformed remote Trash mount information")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_parser_keeps_the_deepest_matching_mount_and_decodes_kernel_escapes() {
        let mounts = Mounts::parse(
            b"8 1 0:12 / /tmp/a\\040b\\011c\\012d\\134e rw - tmpfs tmpfs rw\n1 0 8:1 / / rw - ext4 root rw\n",
        )
        .unwrap();
        let mount = mounts.at(b"/tmp/a b\tc\nd\\e/file").unwrap();
        assert_eq!(mount.id, 8);
        assert_eq!(mount.point, b"/tmp/a b\tc\nd\\e");
        assert_eq!(mounts.at(b"/tmp/elsewhere").unwrap().id, 1);
    }

    #[test]
    fn mount_parser_refuses_incomplete_and_malformed_kernel_records() {
        for bytes in [
            b"1 0 8:1 / / rw - ext4 root rw".as_slice(),
            b"1 0 8:1 / / - ext4 root rw\n",
            b"1 0 8:1 relative / rw - ext4 root rw\n",
            b"1 0 8:1 / /bad\\000 rw - ext4 root rw\n",
        ] {
            assert!(matches!(Mounts::parse(bytes), Err(error)
                if error.kind() == io::ErrorKind::Unsupported));
        }
    }
}
