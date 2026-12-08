use std::{borrow::Cow, io};

use russh::keys::{HashAlg, PublicKey};

use super::{algorithms, invalid, read::Options};

const USER_SIGNATURES: &[&str] = &[
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "rsa-sha2-512",
    "rsa-sha2-256",
];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct KeyPolicy {
    signatures: Option<Cow<'static, [&'static str]>>,
    min_rsa_bits: usize,
}

impl KeyPolicy {
    pub(super) fn read(options: &Options) -> io::Result<Self> {
        let signatures = options
            .value("pubkeyacceptedalgorithms")
            .map(|value| {
                algorithms::preference(
                    "PubkeyAcceptedAlgorithms",
                    Some(value),
                    Cow::Borrowed(USER_SIGNATURES),
                    &[],
                )
            })
            .transpose()?;
        let min_rsa_bits = options
            .value("requiredrsasize")
            .map(|value| value.parse::<usize>().map(|bits| bits.max(1024)))
            .transpose()
            .map_err(|_| invalid("Invalid RequiredRSASize"))?
            .unwrap_or_default();
        Ok(Self {
            signatures,
            min_rsa_bits,
        })
    }

    pub(crate) fn permits(&self, key: &PublicKey) -> bool {
        if key.algorithm().is_rsa() {
            return self.permits_host_key(key) && self.rsa_hashes().next().is_some();
        }
        self.signatures
            .as_deref()
            .is_none_or(|algorithms| algorithms.contains(&key.algorithm().as_str()))
    }

    pub(crate) fn permits_host_key(&self, key: &PublicKey) -> bool {
        let Some(rsa) = key.key_data().rsa() else {
            return true;
        };
        if self.min_rsa_bits == 0 {
            return true;
        }
        let Some((first, remaining)) = rsa.n().as_positive_bytes().and_then(<[u8]>::split_first)
        else {
            return false;
        };
        let bits = remaining.len() * 8 + (8 - first.leading_zeros() as usize);
        bits >= self.min_rsa_bits
    }

    pub(crate) fn permits_rsa_hash(&self, hash: HashAlg) -> bool {
        self.rsa_hashes().any(|permitted| permitted == hash)
    }

    pub(crate) fn rsa_hashes(&self) -> impl Iterator<Item = HashAlg> + '_ {
        self.signatures
            .as_deref()
            .unwrap_or(USER_SIGNATURES)
            .iter()
            .filter_map(|name| match *name {
                "rsa-sha2-512" => Some(HashAlg::Sha512),
                "rsa-sha2-256" => Some(HashAlg::Sha256),
                _ => None,
            })
    }
}
