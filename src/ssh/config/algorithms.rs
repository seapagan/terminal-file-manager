//! Apply OpenSSH lists within TFM's allowed transport algorithms.
use std::{borrow::Cow, io};

use russh::{Preferred, cipher, kex};

use super::{invalid, read::Options};

const EXTENSIONS: [kex::Name; 4] = [
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];

pub(super) fn preferences(options: &Options) -> io::Result<Preferred> {
    Ok(Preferred {
        cipher: ciphers(options.value("ciphers"))?,
        mac: macs(options.value("macs"))?,
        kex: exchanges(options.value("kexalgorithms"))?,
        ..Preferred::DEFAULT
    })
}

pub(super) fn ciphers(value: Option<&str>) -> io::Result<Cow<'static, [cipher::Name]>> {
    preference(
        "Ciphers",
        value,
        Preferred::DEFAULT.cipher,
        &[cipher::AES_128_GCM],
    )
}

pub(super) fn macs(value: Option<&str>) -> io::Result<Cow<'static, [russh::mac::Name]>> {
    preference("MACs", value, Preferred::DEFAULT.mac, &[])
}

pub(super) fn exchanges(value: Option<&str>) -> io::Result<Cow<'static, [kex::Name]>> {
    let Some(value) = value else {
        return Ok(Preferred::DEFAULT.kex);
    };
    let defaults = Preferred::DEFAULT
        .kex
        .iter()
        .copied()
        .filter(|name| !EXTENSIONS.contains(name))
        .collect();
    let allowed = [
        kex::ECDH_SHA2_NISTP256,
        kex::ECDH_SHA2_NISTP384,
        kex::ECDH_SHA2_NISTP521,
    ];
    let mut list = preference("KexAlgorithms", Some(value), Cow::Owned(defaults), &allowed)?;
    list.to_mut().extend(EXTENSIONS);
    Ok(list)
}

pub(super) fn preference<T: AsRef<str> + Copy + Eq + 'static>(
    directive: &str,
    value: Option<&str>,
    defaults: Cow<'static, [T]>,
    additional: &[T],
) -> io::Result<Cow<'static, [T]>> {
    let Some(value) = value else {
        return Ok(defaults);
    };
    let modifier = value.chars().next().filter(|ch| "+-^".contains(*ch));
    let names = modifier.map_or(value, |ch| &value[ch.len_utf8()..]);
    let mut result = match modifier {
        Some('-') => remove(&defaults, names)?,
        Some('+') => {
            let mut result = defaults.to_vec();
            result.extend(explicit(directive, names, &defaults, additional)?);
            result
        }
        _ => explicit(directive, names, &defaults, additional)?,
    };
    if modifier == Some('^') {
        result.extend(defaults.iter().copied());
    }
    if result.is_empty() {
        return Err(invalid(&format!(
            "{directive} permits no supported algorithms"
        )));
    }
    Ok(Cow::Owned(in_order(result)))
}

fn in_order<T: Copy + Eq>(items: Vec<T>) -> Vec<T> {
    let mut unique = Vec::new();
    for item in items {
        if !unique.contains(&item) {
            unique.push(item)
        }
    }
    unique
}

fn explicit<T: AsRef<str> + Copy>(
    directive: &str,
    names: &str,
    defaults: &[T],
    additional: &[T],
) -> io::Result<Vec<T>> {
    let mut supported = Vec::new();
    for name in names.split(',') {
        if name.is_empty() {
            return Err(invalid(&format!("Empty {directive} algorithm name")));
        }
        if !algorithm_name(name) {
            return Err(invalid(&format!(
                "Invalid {directive} algorithm name: {name}"
            )));
        }
        supported.extend(
            defaults
                .iter()
                .chain(additional)
                .find(|value| value.as_ref() == name)
                .copied(),
        );
    }
    if supported.is_empty() {
        return Err(invalid(&format!(
            "{directive} permits no supported algorithms"
        )));
    }
    Ok(supported)
}

pub(super) fn algorithm_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"-._@".contains(&ch))
}

pub(super) fn valid_list(value: &str) -> bool {
    if let Some(patterns) = value.strip_prefix('-') {
        return patterns.split(',').all(|pattern| !pattern.is_empty());
    }
    value
        .strip_prefix(['+', '^'])
        .unwrap_or(value)
        .split(',')
        .all(algorithm_name)
}

fn remove<T: AsRef<str> + Copy>(defaults: &[T], names: &str) -> io::Result<Vec<T>> {
    let mut patterns = globset::GlobSetBuilder::new();
    for name in names.split(',') {
        if name.is_empty() {
            return Err(invalid("Empty SSH algorithm pattern"));
        }
        patterns.add(
            globset::GlobBuilder::new(name)
                .backslash_escape(false)
                .build()
                .map_err(io::Error::other)?,
        );
    }
    let patterns = patterns.build().map_err(io::Error::other)?;
    Ok(defaults
        .iter()
        .copied()
        .filter(|item| !patterns.is_match(item.as_ref()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_replace_remove_append_and_prepend_without_enabling_legacy_algorithms() {
        let original = Preferred::DEFAULT.cipher;
        let listed = |value| {
            preference(
                "Ciphers",
                Some(value),
                original.clone(),
                &[cipher::AES_128_GCM],
            )
        };
        assert_eq!(
            listed("aes128-ctr").unwrap().as_ref(),
            [cipher::AES_128_CTR]
        );
        let ordered = listed("^aes128-cbc,aes128-gcm@openssh.com,aes256-gcm@openssh.com").unwrap();
        assert_eq!(
            ordered[..3],
            [
                cipher::AES_128_GCM,
                cipher::AES_256_GCM,
                cipher::CHACHA20_POLY1305
            ]
        );
        assert_eq!(ordered.len(), original.len() + 1);
        assert_eq!(
            listed("+aes128-cbc,aes128-gcm@openssh.com").unwrap().last(),
            Some(&cipher::AES_128_GCM)
        );
        assert!(
            listed("-aes*-ctr")
                .unwrap()
                .iter()
                .all(|item| !item.as_ref().ends_with("-ctr"))
        );
        assert!(listed("-*").is_err());
        assert!(listed("^aes128-cbc").is_err());
    }
}
