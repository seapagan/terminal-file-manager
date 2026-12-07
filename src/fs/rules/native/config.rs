use super::{CONFIG_BYTES, ReadBudget, native_path, optional, read_regular};
use crate::fs::rules::excludes_file;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

pub(super) fn global_excludes(
    root: &Path,
    git: &Path,
    budget: &mut ReadBudget,
) -> io::Result<Option<PathBuf>> {
    let home = env::home_dir();
    let xdg = env_path("XDG_CONFIG_HOME")
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| home.as_ref().map(|path| path.join(".config")));
    let mut selected = None;
    for source in sources(git, home.as_deref(), xdg.as_deref())?
        .into_iter()
        .flatten()
    {
        if let Some(path) = configured(&source, budget)? {
            selected = Some(path);
        }
    }
    let Some(path) = selected.as_deref() else {
        return Ok(xdg.map(|xdg| xdg.join("git/ignore")));
    };
    let path = native_path(path)?;
    if disables_source(path) {
        return Ok(None);
    }
    Ok(Some(match (path.strip_prefix("~"), home) {
        (Ok(relative), Some(home)) => home.join(relative),
        _ => root.join(path),
    }))
}

fn sources(
    git: &Path,
    home: Option<&Path>,
    xdg: Option<&Path>,
) -> io::Result<[Option<PathBuf>; 4]> {
    let system = (!skip_system_config()?)
        .then(|| env_path("GIT_CONFIG_SYSTEM").unwrap_or_else(|| PathBuf::from("/etc/gitconfig")));
    let global = env_path("GIT_CONFIG_GLOBAL");
    let xdg_config = global
        .is_none()
        .then(|| xdg.map(|dir| dir.join("git/config")))
        .flatten();
    let home_config = global.or_else(|| home.map(|dir| dir.join(".gitconfig")));
    Ok([system, xdg_config, home_config, Some(git.join("config"))])
}

fn configured(source: &Path, budget: &mut ReadBudget) -> io::Result<Option<Vec<u8>>> {
    // Git's explicit null overrides disable a config source without opening a device.
    if disables_source(source) {
        return Ok(None);
    }
    let Some(metadata) = optional(fs::metadata(source))? else {
        return Ok(None);
    };
    let contents = read_regular(source, &metadata, CONFIG_BYTES, budget, true)?;
    excludes_file(&contents)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", source.display())))
}

fn disables_source(path: &Path) -> bool {
    let path = path.as_os_str();
    path.is_empty() || path == "/dev/null" || (cfg!(windows) && path.eq_ignore_ascii_case("NUL"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).map(PathBuf::from)
}

fn skip_system_config() -> io::Result<bool> {
    let Some(value) = env::var_os("GIT_CONFIG_NOSYSTEM") else {
        return Ok(false);
    };
    value.to_str().and_then(git_boolean).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Git boolean in GIT_CONFIG_NOSYSTEM",
        )
    })
}

fn git_boolean(value: &str) -> Option<bool> {
    if ["true", "yes", "on"]
        .iter()
        .any(|word| word.eq_ignore_ascii_case(value))
    {
        return Some(true);
    }
    if ["", "false", "no", "off"]
        .iter()
        .any(|word| word.eq_ignore_ascii_case(value))
    {
        return Some(false);
    }
    git_integer(value).map(|number| number != 0)
}

fn git_integer(value: &str) -> Option<i32> {
    let (digits, multiplier) = integer_scale(value.trim_ascii_start());
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(digits);
    let (unsigned, radix) = if let Some(hex) = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        (hex, 16)
    } else if unsigned.starts_with('0') {
        (unsigned, 8)
    } else {
        (unsigned, 10)
    };
    if !unsigned.as_bytes().first()?.is_ascii_hexdigit() {
        return None;
    }
    let magnitude = i64::from_str_radix(unsigned, radix)
        .ok()?
        .checked_mul(multiplier)?;
    let signed = if digits.starts_with('-') {
        -magnitude
    } else {
        magnitude
    };
    i32::try_from(signed).ok()
}

fn integer_scale(value: &str) -> (&str, i64) {
    let end = value.len().saturating_sub(1);
    let multiplier = match value.get(end..) {
        Some("k" | "K") => 1024,
        Some("m" | "M") => 1024 * 1024,
        Some("g" | "G") => 1024 * 1024 * 1024,
        _ => return (value, 1),
    };
    (&value[..end], multiplier)
}
