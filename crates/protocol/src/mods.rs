//! Mod sync messages (T3-07, `networking-protocol.md`, "Mod sync"): the
//! server's mod manifest and the limits of the packages it lists.

use bitcode::{Decode, Encode};

use crate::{MAX_NAME_LEN, ProtocolError, check, check_text};

/// Most mods in one manifest.
pub const MAX_MODS: usize = 64;
/// Largest package before compression.
pub const MAX_PACKAGE_RAW: u32 = 32 << 20;
/// Largest package as transferred (compressed).
pub const MAX_PACKAGE_PACKED: u32 = 33 << 20;
/// Largest sum of the raw sizes of all packages of a manifest.
pub const MAX_MANIFEST_RAW: u64 = 128 << 20;
/// Bytes of an ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;

/// Where a listed mod runs. Server-only mods are not listed: a client gets
/// nothing of them.
#[derive(Encode, Decode, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModSide {
    /// Only on the client.
    Client,
    /// On both sides.
    Both,
}

/// Who signed a package.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct Publisher {
    /// The publisher's ed25519 public key.
    pub key: [u8; 32],
    /// The signature over the mod's id, version and package hash
    /// ([`SIGNATURE_LEN`] bytes).
    pub signature: Vec<u8>,
}

/// One mod of the server's manifest.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct ModEntry {
    /// The mod id.
    pub id: String,
    /// The mod version.
    pub version: String,
    /// Where it runs.
    pub side: ModSide,
    /// SHA-256 of the uncompressed package.
    pub sha256: [u8; 32],
    /// Size of the uncompressed package.
    pub raw_size: u32,
    /// Size of the compressed package as transferred.
    pub packed_size: u32,
    /// The publisher's signature, if the mod is signed. A client installs
    /// only signed packages; it accepts an unsigned entry only when it
    /// already has identical files.
    pub publisher: Option<Publisher>,
}

/// The mods a server runs that a client needs, in load order.
#[derive(Encode, Decode, Clone, Debug, PartialEq, Eq)]
pub struct ModManifest {
    /// The server's build id.
    pub build: String,
    /// The mods, in load order.
    pub mods: Vec<ModEntry>,
}

/// Mod ids are also folder and namespace names.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NAME_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl ModManifest {
    /// Checks the manifest's limits.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_text(&self.build, MAX_NAME_LEN, "build id")?;
        check(self.mods.len() <= MAX_MODS, "too many mods")?;
        let mut total = 0u64;
        for (i, m) in self.mods.iter().enumerate() {
            check(valid_id(&m.id), "mod id")?;
            check(!self.mods[..i].iter().any(|o| o.id == m.id), "mod twice")?;
            check_text(&m.version, MAX_NAME_LEN, "mod version")?;
            check(m.raw_size <= MAX_PACKAGE_RAW, "package too large")?;
            check(m.packed_size <= MAX_PACKAGE_PACKED, "package too large")?;
            if let Some(p) = &m.publisher {
                check(p.signature.len() == SIGNATURE_LEN, "signature length")?;
            }
            total += u64::from(m.raw_size);
        }
        check(total <= MAX_MANIFEST_RAW, "mods too large together")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, ServerControl};

    #[test]
    fn manifest_limits() {
        let entry = ModEntry {
            id: "pipes".into(),
            version: "0.1.0".into(),
            side: ModSide::Both,
            sha256: [1; 32],
            raw_size: 10,
            packed_size: 10,
            publisher: None,
        };
        let manifest = |mods: Vec<ModEntry>| {
            ServerControl::ModManifest(ModManifest {
                build: "classic".into(),
                mods,
            })
        };
        let ok = manifest(vec![entry.clone()]);
        let bytes = ok.encode().expect("encode");
        assert_eq!(ServerControl::decode(&bytes).expect("decode"), ok);
        let with = |f: fn(&mut ModEntry)| {
            let mut e = entry.clone();
            f(&mut e);
            manifest(vec![e])
        };
        for bad in [
            with(|e| e.id = "../x".into()),
            with(|e| e.raw_size = MAX_PACKAGE_RAW + 1),
            with(|e| e.packed_size = MAX_PACKAGE_PACKED + 1),
            with(|e| {
                e.publisher = Some(Publisher {
                    key: [0; 32],
                    signature: vec![0; 3],
                });
            }),
            manifest(vec![entry.clone(), entry.clone()]),
        ] {
            assert!(bad.encode().is_err(), "{bad:?}");
        }
    }
}
