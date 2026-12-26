//! The version manifest (`<channel>/manifest.json`) and its detached ed25519
//! signature (`<channel>/manifest.json.sig`, hex, over the file's exact bytes).

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{CLIENT_EXE, Error, Result, from_hex, to_hex};

/// The manifest format this updater reads.
pub const FORMAT: u32 = 1;
/// The largest manifest accepted.
pub const MAX_MANIFEST_BYTES: u64 = 1 << 20;
/// The largest signature file accepted.
pub const MAX_SIGNATURE_BYTES: u64 = 256;
/// The largest installed file accepted.
pub const MAX_FILE_BYTES: u64 = 1 << 30;

/// One release of one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`FORMAT`].
    pub format: u32,
    /// `stable` or `beta`; a manifest is only used for its own channel.
    pub channel: String,
    /// Grows with every publication of the channel: an older manifest, even
    /// with a valid signature, is refused.
    pub serial: u64,
    /// The release's version; names the folder under `versions/`.
    pub version: String,
    /// What each platform installs, by [`crate::platform`] name.
    pub platforms: BTreeMap<String, Platform>,
}

/// A release for one platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Platform {
    /// The files of the version folder.
    pub files: Vec<FileEntry>,
    /// The updater binary that goes with this release, if it is shipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updater: Option<FileEntry>,
}

/// One installed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative path with `/` separators.
    pub path: String,
    /// Size of the installed file.
    pub size: u64,
    /// SHA-256 of the installed file, hex.
    pub sha256: String,
    /// Set the executable bit (Unix).
    #[serde(default)]
    pub executable: bool,
    /// The whole file, zstd-compressed.
    pub full: Artifact,
    /// `zstd --patch-from` deltas from earlier contents of this path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deltas: Vec<Delta>,
}

/// A downloadable file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Path relative to the release root.
    pub url: String,
    /// Size of the download.
    pub size: u64,
    /// SHA-256 of the download, hex.
    pub sha256: String,
}

/// A delta from one content to the entry's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    /// SHA-256 of the file the delta applies to.
    pub from: String,
    /// The delta.
    pub artifact: Artifact,
}

/// A safe file or folder name: ASCII letters, digits, `._+-`, not starting
/// or ending with a dot.
#[must_use]
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// A relative path that stays inside its folder on every platform.
#[must_use]
pub fn is_safe_path(path: &str) -> bool {
    path.len() <= 512 && path.split('/').all(is_safe_name)
}

/// The signature file's content for `manifest` bytes.
#[must_use]
pub fn sign(manifest: &[u8], key: &SigningKey) -> String {
    format!("{}\n", to_hex(&key.sign(manifest).to_bytes()))
}

/// Parses a public key from hex.
pub fn public_key(hex: &str) -> Result<VerifyingKey> {
    let bad = || Error::Other("the public key is not 64 hex digits of an ed25519 key".into());
    let bytes = from_hex::<32>(hex).ok_or_else(bad)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| bad())
}

/// Checks the signature, then parses and validates the manifest. Nothing in
/// `manifest` is read before the signature holds.
pub fn verify(manifest: &[u8], signature: &[u8], key: &VerifyingKey) -> Result<Manifest> {
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(from_hex::<64>)
        .ok_or(Error::Signature)?;
    key.verify_strict(manifest, &Signature::from_bytes(&signature))
        .map_err(|_| Error::Signature)?;
    let parsed: Manifest =
        serde_json::from_slice(manifest).map_err(|e| Error::Manifest(e.to_string()))?;
    parsed.validate()?;
    Ok(parsed)
}

impl Manifest {
    /// Rules a manifest must follow besides being signed.
    pub fn validate(&self) -> Result<()> {
        let refuse = |why: String| Err(Error::Manifest(why));
        if self.format != FORMAT {
            return refuse(format!("format {} is not supported", self.format));
        }
        if !is_safe_name(&self.version) {
            return refuse(format!("bad version name {:?}", self.version));
        }
        for (name, platform) in &self.platforms {
            let mut paths = BTreeSet::new();
            for file in platform.files.iter().chain(&platform.updater) {
                if !is_safe_path(&file.path) {
                    return refuse(format!("bad path {:?}", file.path));
                }
                if file.size > MAX_FILE_BYTES {
                    return refuse(format!("{} is too large", file.path));
                }
                let urls =
                    std::iter::once(&file.full).chain(file.deltas.iter().map(|d| &d.artifact));
                for artifact in urls {
                    if !is_safe_path(&artifact.url) || artifact.size > MAX_FILE_BYTES {
                        return refuse(format!("bad download {:?}", artifact.url));
                    }
                }
            }
            for file in &platform.files {
                // Windows file names ignore case.
                if !paths.insert(file.path.to_ascii_lowercase()) {
                    return refuse(format!("{} is listed twice", file.path));
                }
            }
            let client = if name.starts_with("windows-") {
                "client.exe"
            } else if name.starts_with(std::env::consts::OS) {
                CLIENT_EXE
            } else {
                "client"
            };
            if !platform.files.iter().any(|f| f.path == client) {
                return refuse(format!("{name} has no {client}"));
            }
        }
        Ok(())
    }
}
