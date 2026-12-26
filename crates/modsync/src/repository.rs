//! What a server offers: the manifest of the mods its players need and the
//! compressed packages, built once at start.

use std::collections::HashMap;
use std::sync::Arc;

use protocol::{ModEntry, ModManifest, ModSide};
use sha2::{Digest, Sha256};
use world::ModSet;
use world::manifest::Side;

use crate::{Error, client_package, read_signature, verify};

/// A server's mod manifest and packages.
#[derive(Debug, Clone)]
pub struct Repository {
    manifest: ModManifest,
    packages: HashMap<[u8; 32], Arc<[u8]>>,
    hash: [u8; 32],
}

/// The `mod_manifest_hash` of `Welcome`: the id, version and package hash of
/// every listed mod, in load order. Signatures are not part of it: signing a
/// mod again does not change what the game runs.
#[must_use]
pub fn manifest_hash(manifest: &ModManifest) -> [u8; 32] {
    let mut h = Sha256::new();
    for m in &manifest.mods {
        for text in [&m.id, &m.version] {
            h.update(text.as_bytes());
            h.update([0]);
        }
        h.update(m.sha256);
    }
    h.finalize().into()
}

impl Repository {
    /// Packs every mod of the set that a client needs (not `side =
    /// "server"`). A `mod.sig` that does not match the files is an error, so
    /// a server never offers what every client would refuse.
    pub fn build(mods: &ModSet) -> Result<Self, Error> {
        let mut entries = Vec::new();
        let mut packages = HashMap::new();
        for info in mods.mods() {
            let side = match info.code.side {
                Side::Server => continue,
                Side::Client => ModSide::Client,
                Side::Both => ModSide::Both,
            };
            let package = client_package(info)?;
            let packed = package.pack()?;
            let entry = ModEntry {
                id: info.id.clone(),
                version: info.version.clone(),
                side,
                sha256: package.sha256(),
                raw_size: package.raw_size(),
                packed_size: packed.len() as u32,
                publisher: read_signature(&info.dir)?,
            };
            if let Some(p) = &entry.publisher {
                verify(&entry, p).map_err(|_| {
                    Error::Signature(format!(
                        "mod {}: {} does not match its files (sign it again)",
                        entry.id,
                        crate::SIGNATURE_FILE
                    ))
                })?;
            }
            packages.insert(entry.sha256, Arc::from(packed));
            entries.push(entry);
        }
        let manifest = ModManifest {
            build: mods.build().to_owned(),
            mods: entries,
        };
        manifest
            .validate()
            .map_err(|e| Error::Io(format!("build {}: {e}", manifest.build)))?;
        let hash = manifest_hash(&manifest);
        Ok(Self {
            manifest,
            packages,
            hash,
        })
    }

    /// The manifest sent to clients.
    #[must_use]
    pub fn manifest(&self) -> &ModManifest {
        &self.manifest
    }

    /// [`manifest_hash`] of the manifest.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        self.hash
    }

    /// The compressed package with this SHA-256.
    #[must_use]
    pub fn package(&self, sha256: &[u8; 32]) -> Option<Arc<[u8]>> {
        self.packages.get(sha256).cloned()
    }
}
