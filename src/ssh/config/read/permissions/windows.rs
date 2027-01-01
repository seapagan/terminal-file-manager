use super::Source;
use crate::owner::windows::check_ssh_config;
use std::{fs::File, io};

pub(super) fn check(file: &File, source: Source<'_>, _: bool) -> io::Result<()> {
    check_ssh_config(file, matches!(source, Source::User(_)))
}
