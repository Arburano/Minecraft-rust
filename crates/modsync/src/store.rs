//! The client's side: a content-addressed cache of packages and the
//! publisher keys the player trusts.
//!
//! ```text
//! <root>/packages/<sha256>/   one mod's files
//! <root>/staging/             packages being written
//! <root>/trust.toml           trusted publishers and the publisher of each mod
//! ```
//!
//! Key trust (open question 28, "For now" value): a key is trusted on first
//! use after the player agrees, and a changed key for a known mod is refused.
//! // OPEN-QUESTION: 28

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use protocol::{ModEntry, ModManifest, ModSide};
use serde::{Deserialize, Serialize};
use world::ModSet;
use world::manifest::Side;
use world::modset::ModInfo;

use crate::{Error, Package, PackageError, client_package, io_error, to_hex, verify};

/// Why a server's mods cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    /// A mod the client lacks is not signed.
    #[error("mod {0} is not signed by its publisher, so it cannot be installed")]
    Unsigned(String),
    /// A known mod is now signed by another key.
    #[error(
        "mod {id} is now signed by another publisher (was {was}, now {now}); it is not installed"
    )]
    PublisherChanged {
        /// The mod.
        id: String,
        /// The trusted key's fingerprint.
        was: String,
        /// The offered key's fingerprint.
        now: String,
    },
    /// Anything else: a bad signature, a bad package, a file error.
    #[error(transparent)]
    Other(#[from] Error),
}

/// Where a listed mod's files come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The player's own installed mod has identical files.
    Installed(PathBuf),
    /// The cache has the package.
    Cached,
    /// It has to be downloaded.
    Download,
}

/// What joining a server needs.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The server's manifest.
    pub manifest: ModManifest,
    /// The source of each manifest entry.
    pub sources: Vec<Source>,
    /// Publisher keys the player has not agreed to yet.
    pub new_publishers: Vec<[u8; 32]>,
}

impl Plan {
    /// The entries to download.
    pub fn downloads(&self) -> impl Iterator<Item = &ModEntry> {
        self.manifest
            .mods
            .iter()
            .zip(&self.sources)
            .filter_map(|(m, s)| (*s == Source::Download).then_some(m))
    }

    /// Bytes to transfer.
    #[must_use]
    pub fn download_size(&self) -> u64 {
        self.downloads().map(|m| u64::from(m.packed_size)).sum()
    }

    /// The mods signed by a publisher the player has not agreed to.
    pub fn from_new_publishers(&self) -> impl Iterator<Item = &ModEntry> {
        self.manifest.mods.iter().filter(|m| {
            m.publisher
                .as_ref()
                .is_some_and(|p| self.new_publishers.contains(&p.key))
        })
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trust {
    #[serde(default)]
    publishers: BTreeSet<String>,
    #[serde(default)]
    mods: BTreeMap<String, String>,
}

/// The cache and trust store under one folder.
#[derive(Debug, Clone)]
pub struct ModStore {
    root: PathBuf,
}

impl ModStore {
    /// A store in `root` (created when first written).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The folder of the cached package with this hash.
    #[must_use]
    pub fn package_dir(&self, sha256: &[u8; 32]) -> PathBuf {
        self.root.join("packages").join(to_hex(sha256))
    }

    fn trust(&self) -> Result<Trust, Error> {
        let path = self.root.join("trust.toml");
        match std::fs::read_to_string(&path) {
            // A damaged trust file is an error: ignoring it would forget
            // which key each mod had.
            Ok(text) => {
                toml::from_str(&text).map_err(|e| Error::Io(format!("{}: {e}", path.display())))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Trust::default()),
            Err(e) => Err(io_error(&path, &e)),
        }
    }

    /// Whether the cache holds exactly the files of this hash. A damaged or
    /// altered folder is not used.
    fn cached(&self, sha256: &[u8; 32]) -> bool {
        Package::read_dir(&self.package_dir(sha256)).is_ok_and(|p| p.sha256() == *sha256)
    }

    /// Decides what to use and download for `manifest`, given the player's
    /// installed mods. Signatures and pinned keys are checked here, before
    /// anything is downloaded or asked.
    pub fn plan(
        &self,
        manifest: ModManifest,
        installed: &BTreeMap<String, ModInfo>,
    ) -> Result<Plan, PlanError> {
        manifest
            .validate()
            .map_err(|e| Error::Io(format!("server mod list: {e}")))?;
        let trust = self.trust()?;
        let mut sources = Vec::with_capacity(manifest.mods.len());
        let mut new_publishers = Vec::new();
        for entry in &manifest.mods {
            // The player's own files need no signature.
            if let Some(info) = installed.get(&entry.id)
                && client_package(info).is_ok_and(|p| p.sha256() == entry.sha256)
            {
                sources.push(Source::Installed(info.dir.clone()));
                continue;
            }
            // OPEN-QUESTION: 41 — unsigned mods are never installed.
            let Some(publisher) = &entry.publisher else {
                return Err(PlanError::Unsigned(entry.id.clone()));
            };
            verify(entry, publisher)?;
            let key = to_hex(&publisher.key);
            if let Some(pinned) = trust.mods.get(&entry.id)
                && *pinned != key
            {
                return Err(PlanError::PublisherChanged {
                    id: entry.id.clone(),
                    was: crate::from_hex(pinned)
                        .map_or_else(|| pinned.clone(), |k| crate::fingerprint(&k)),
                    now: crate::fingerprint(&publisher.key),
                });
            }
            if !trust.publishers.contains(&key) && !new_publishers.contains(&publisher.key) {
                new_publishers.push(publisher.key);
            }
            sources.push(if self.cached(&entry.sha256) {
                Source::Cached
            } else {
                Source::Download
            });
        }
        Ok(Plan {
            manifest,
            sources,
            new_publishers,
        })
    }

    /// Remembers the publishers of a plan's mods. Call only after the player
    /// agreed to [`Plan::new_publishers`].
    pub fn accept(&self, plan: &Plan) -> Result<(), Error> {
        let mut trust = self.trust()?;
        for (entry, source) in plan.manifest.mods.iter().zip(&plan.sources) {
            if matches!(source, Source::Installed(_)) {
                continue;
            }
            if let Some(p) = &entry.publisher {
                verify(entry, p)?;
                let key = to_hex(&p.key);
                trust.publishers.insert(key.clone());
                trust.mods.entry(entry.id.clone()).or_insert(key);
            }
        }
        let text = toml::to_string(&trust).map_err(|e| Error::Io(e.to_string()))?;
        std::fs::create_dir_all(&self.root).map_err(|e| io_error(&self.root, &e))?;
        let path = self.root.join("trust.toml");
        let tmp = self.root.join("trust.toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| io_error(&tmp, &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io_error(&path, &e))
    }

    /// Puts a downloaded package into the cache after checking its size,
    /// hash, signature, paths and content. Nothing is written if any check
    /// fails.
    pub fn install(&self, entry: &ModEntry, packed: &[u8]) -> Result<(), Error> {
        let publisher = entry.publisher.as_ref().ok_or_else(|| {
            Error::Signature(format!("mod {} is not signed by its publisher", entry.id))
        })?;
        verify(entry, publisher)?;
        let package = Package::unpack(packed, &entry.sha256, entry.raw_size)?;
        let staging = self.root.join("staging");
        std::fs::create_dir_all(&staging).map_err(|e| io_error(&staging, &e))?;
        let tmp = staging.join(format!("{}-{}", to_hex(&entry.sha256), std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let written = package
            .write_to(&tmp)
            .and_then(|()| check_content(entry, &tmp, &package));
        if let Err(e) = written {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        let dir = self.package_dir(&entry.sha256);
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_error(parent, &e))?;
        }
        if self.cached(&entry.sha256) {
            let _ = std::fs::remove_dir_all(&tmp);
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&tmp, &dir).map_err(|e| io_error(&dir, &e))
    }

    /// The mod set to play with, after every download is installed and the
    /// publishers are accepted. Cached files are hashed again, so nothing
    /// altered since its installation is loaded.
    pub fn resolve(&self, plan: &Plan) -> Result<ModSet, Error> {
        let trust = self.trust()?;
        let mut mods = Vec::with_capacity(plan.manifest.mods.len());
        for (entry, source) in plan.manifest.mods.iter().zip(&plan.sources) {
            let info = match source {
                Source::Installed(dir) => {
                    let info = ModInfo::read(dir)?;
                    if client_package(&info)?.sha256() != entry.sha256 {
                        return Err(PackageError::Hash.into());
                    }
                    info
                }
                Source::Cached | Source::Download => {
                    let agreed = entry.publisher.as_ref().is_some_and(|p| {
                        verify(entry, p).is_ok()
                            && trust.mods.get(&entry.id) == Some(&to_hex(&p.key))
                    });
                    if !agreed {
                        return Err(Error::Signature(format!(
                            "mod {}: its publisher was not accepted",
                            entry.id
                        )));
                    }
                    if !self.cached(&entry.sha256) {
                        return Err(PackageError::Hash.into());
                    }
                    ModInfo::read(&self.package_dir(&entry.sha256))?
                }
            };
            mods.push(info);
        }
        Ok(ModSet::from_mods(&plan.manifest.build, mods)?)
    }
}

/// The package's `mod.toml` must be the mod the manifest announced, and it may
/// hold only what a client gets ([`client_package`]).
fn check_content(entry: &ModEntry, dir: &Path, package: &Package) -> Result<(), Error> {
    let refuse =
        |why: &str| -> Error { PackageError::Content(format!("mod {}: {why}", entry.id)).into() };
    let info = ModInfo::read(dir)?;
    if info.id != entry.id || info.version != entry.version {
        return Err(refuse("mod.toml names another mod or version"));
    }
    let side = match info.code.side {
        Side::Client => Some(ModSide::Client),
        Side::Both => Some(ModSide::Both),
        Side::Server => None,
    };
    if side != Some(entry.side) {
        return Err(refuse("mod.toml has another side"));
    }
    let client = info.code.client.as_deref();
    if client.is_some_and(|c| !package.files().contains_key(c)) {
        return Err(refuse("the client component is missing"));
    }
    let extra = package.files().keys().any(|p| {
        let allowed = p == "mod.toml" || p.starts_with("data/") || p.starts_with("assets/");
        // Code only where the manifest declares it.
        Some(p.as_str()) != client && (!allowed || p.to_ascii_lowercase().ends_with(".wasm"))
    });
    if extra {
        return Err(refuse("the package has files a client does not take"));
    }
    Ok(())
}
