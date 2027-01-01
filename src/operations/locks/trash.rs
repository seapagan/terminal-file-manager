use super::{Claim, invalid};
use crate::operations::{OperationPath, Preview};
use std::io;

pub(super) fn add_trash_claims(
    preview: &Preview,
    source: &OperationPath,
    claims: &mut Vec<Claim>,
) -> io::Result<()> {
    let OperationPath::Sftp(root) = source else {
        return Err(invalid("SFTP Trash claim requires a remote source"));
    };
    let trash = preview
        .sftp_trash(root)
        .ok_or_else(|| invalid("Missing approved SFTP Trash paths"))?;
    for path in [&trash.payload, &trash.info]
        .into_iter()
        .chain(&trash.store.missing)
    {
        claims.push(Claim::Sftp {
            path: path.clone(),
            write: true,
            retry_directory: false,
        });
    }
    Ok(())
}
