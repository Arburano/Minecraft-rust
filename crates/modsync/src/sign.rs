//! Publisher keys and signatures. A publisher signs the client package of a
//! mod; the signature and public key live in the mod folder's `mod.sig`.

use std::path::Path;

use ed25519_dalek::{Signature, Signer as _, VerifyingKey};
use protocol::{ModEntry, Publisher};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use world::modset::ModInfo;

use crate::{Error, client_package, io_error};

pub use ed25519_dalek::SigningKey;

/// The signature file in a mod folder.
pub const SIGNATURE_FILE: &str = "mod.sig";

/// Lowercase hex.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Exactly `N` bytes written as hex.
#[must_use]
pub fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// A short form of a public key that a player can compare with what the
/// publisher announces: the first 16 bytes of its SHA-256.
#[must_use]
pub fn fingerprint(key: &[u8; 32]) -> String {
    let hash = Sha256::digest(key);
    hash[..16]
        .chunks(2)
        .map(to_hex)
        .collect::<Vec<_>>()
        .join(" ")
}

/// What is signed: the domain, the mod's id and version and the package hash.
fn statement(id: &str, version: &str, sha256: &[u8; 32]) -> Vec<u8> {
    let mut s = b"engine-mod-v1\0".to_vec();
    for text in [id, version] {
        s.extend_from_slice(text.as_bytes());
        s.push(0);
    }
    s.extend_from_slice(sha256);
    s
}

fn sign_statement(id: &str, version: &str, sha256: &[u8; 32], key: &SigningKey) -> Publisher {
    Publisher {
        key: key.verifying_key().to_bytes(),
        signature: key
            .sign(&statement(id, version, sha256))
            .to_bytes()
            .to_vec(),
    }
}

#[cfg(test)]
pub(crate) fn sign_entry(entry: &ModEntry, key: &SigningKey) -> Publisher {
    sign_statement(&entry.id, &entry.version, &entry.sha256, key)
}

/// Checks a publisher's signature over a manifest entry.
pub fn verify(entry: &ModEntry, publisher: &Publisher) -> Result<(), Error> {
    let bad = || {
        Error::Signature(format!(
            "mod {}: the publisher's signature is not valid",
            entry.id
        ))
    };
    let key = VerifyingKey::from_bytes(&publisher.key).map_err(|_| bad())?;
    let signature = Signature::from_slice(&publisher.signature).map_err(|_| bad())?;
    key.verify_strict(
        &statement(&entry.id, &entry.version, &entry.sha256),
        &signature,
    )
    .map_err(|_| bad())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureFile {
    publisher: String,
    signature: String,
}

/// Signs the mod in `dir` and writes its `mod.sig`. Signing again is needed
/// after any change to the files a client gets.
pub fn sign_mod(dir: &Path, key: &SigningKey) -> Result<Publisher, Error> {
    let info = ModInfo::read(dir)?;
    let sha256 = client_package(&info)?.sha256();
    let publisher = sign_statement(&info.id, &info.version, &sha256, key);
    let text = toml::to_string(&SignatureFile {
        publisher: to_hex(&publisher.key),
        signature: to_hex(&publisher.signature),
    })
    .map_err(|e| Error::Signature(e.to_string()))?;
    let path = dir.join(SIGNATURE_FILE);
    std::fs::write(&path, text).map_err(|e| io_error(&path, &e))?;
    Ok(publisher)
}

/// The `mod.sig` of a mod folder, if it has one (not yet verified).
pub fn read_signature(dir: &Path) -> Result<Option<Publisher>, Error> {
    let path = dir.join(SIGNATURE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&path, &e)),
    };
    let bad = || Error::Signature(format!("{}: not a signature file", path.display()));
    let file: SignatureFile = toml::from_str(&text).map_err(|_| bad())?;
    Ok(Some(Publisher {
        key: from_hex::<32>(&file.publisher).ok_or_else(bad)?,
        signature: from_hex::<64>(&file.signature).ok_or_else(bad)?.to_vec(),
    }))
}
