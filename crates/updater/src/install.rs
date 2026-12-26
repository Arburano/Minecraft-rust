//! The installation folder and the update into it.
//!
//! ```text
//! <root>/updater(.exe)
//! <root>/versions/<version>/client(.exe), mods/, builds/
//! <root>/state.json      which version is current; replaced atomically
//! ```
//!
//! A version is assembled in `versions/<version>.partial`, every file is
//! checked, the folder is renamed, and only then does `state.json` point at
//! it. Interrupted at any point, the previous state still holds and the next
//! run starts over.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::manifest::{self, Artifact, FileEntry, Manifest};
use crate::source::Source;
use crate::{Context as _, Error, Result, delta, sha256_file, sha256_hex, write_atomic};

/// What is installed (`state.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The version the game starts from.
    pub current: Option<String>,
    /// The version to go back to; kept until `current` has started once.
    pub previous: Option<String>,
    /// `current` has started successfully.
    pub confirmed: bool,
    /// Versions that did not start; they are not installed again.
    pub failed: BTreeSet<String>,
    /// The newest manifest serial seen, per channel.
    pub serials: BTreeMap<String, u64>,
    /// SHA-256 of a downloaded `updater.new` waiting to be swapped in.
    pub pending_updater: Option<String>,
}

/// An installation folder.
#[derive(Debug, Clone)]
pub struct Install {
    /// The folder.
    pub root: PathBuf,
}

/// What [`Install::update`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The current version is the released one.
    UpToDate,
    /// This version is now current (not yet confirmed).
    Installed(String),
    /// The released version failed to start here before.
    SkippedFailed(String),
}

/// What to install and whom to trust.
pub struct Request<'a> {
    /// Where the release is.
    pub source: &'a dyn Source,
    /// The key manifests must be signed with.
    pub key: &'a VerifyingKey,
    /// `stable` or `beta`.
    pub channel: &'a str,
    /// The manifest's platform name ([`crate::platform`]).
    pub platform: &'a str,
}

impl Install {
    /// The installation in `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `<root>/versions`.
    #[must_use]
    pub fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }

    fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// The saved state; an empty one when there is none or it is damaged
    /// (the next update then installs afresh).
    #[must_use]
    pub fn state(&self) -> State {
        std::fs::read(self.state_file())
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    /// Replaces the saved state atomically.
    pub fn save(&self, state: &State) -> Result<()> {
        let data = serde_json::to_vec_pretty(state).map_err(|e| Error::Other(e.to_string()))?;
        std::fs::create_dir_all(&self.root)
            .context(|| format!("cannot create {}", self.root.display()))?;
        write_atomic(&self.state_file(), &data)
    }

    /// Holds the folder for one updater at a time, until the file is dropped.
    pub fn lock(&self) -> Result<File> {
        std::fs::create_dir_all(&self.root)
            .context(|| format!("cannot create {}", self.root.display()))?;
        let file = File::create(self.root.join("updater.lock"))
            .context(|| "cannot create updater.lock".into())?;
        // The toolchain is pinned to 1.97 (rust-toolchain.toml); the declared
        // minimum is older than what the workspace already needs.
        #[allow(clippy::incompatible_msrv)]
        file.try_lock()
            .map_err(|_| Error::Other("another updater is running".into()))?;
        Ok(file)
    }

    /// Fetches the channel's manifest, checks it and installs its version.
    /// An error leaves the current version as it was. The caller holds
    /// [`Install::lock`].
    pub fn update(&self, request: &Request<'_>, log: &mut dyn FnMut(String)) -> Result<Outcome> {
        let manifest = fetch_manifest(request)?;
        let mut state = self.state();
        let seen = state.serials.get(request.channel).copied().unwrap_or(0);
        if manifest.serial < seen {
            return Err(Error::Manifest(format!(
                "serial {} is older than {seen}, seen before",
                manifest.serial
            )));
        }
        let platform = manifest
            .platforms
            .get(request.platform)
            .ok_or_else(|| Error::Manifest(format!("no release for {}", request.platform)))?;
        state
            .serials
            .insert(request.channel.to_owned(), manifest.serial);
        self.save(&state)?;

        // The updater is a side task: its failure must not block the game.
        if let Some(entry) = &platform.updater
            && let Err(e) = crate::selfupdate::download(self, request.source, entry)
        {
            log(format!("the new updater was not downloaded: {e}"));
        }

        let version = &manifest.version;
        if state.current.as_deref() == Some(version) {
            return Ok(Outcome::UpToDate);
        }
        if state.failed.contains(version) {
            return Ok(Outcome::SkippedFailed(version.clone()));
        }
        log(format!("installing {version}"));

        std::fs::create_dir_all(self.versions())
            .context(|| "cannot create the versions folder".into())?;
        let staging = self.versions().join(format!("{version}.partial"));
        remove_dir(&staging)?;
        let old = state.current.as_ref().map(|v| self.versions().join(v));
        for file in &platform.files {
            build_file(request.source, file, old.as_deref(), &staging, log)?;
        }
        let target = self.versions().join(version);
        // A leftover of a run that stopped before the state was saved.
        remove_dir(&target)?;
        std::fs::rename(&staging, &target)
            .context(|| format!("cannot finish {}", target.display()))?;

        // The fallback stays the newest version known to start.
        let mut state = self.state();
        if state.previous.as_deref() == Some(version) && !state.confirmed {
            // The release went back to the version known to start.
            state.previous = None;
            state.confirmed = true;
        } else {
            if state.confirmed || state.previous.is_none() {
                state.previous = state.current.take();
            }
            state.confirmed = false;
        }
        state.current = Some(version.clone());
        self.save(&state)?;
        self.prune(&state);
        Ok(Outcome::Installed(version.clone()))
    }

    /// Deletes version folders the state does not name. Best effort: a folder
    /// in use (a running game on Windows) stays for the next run.
    pub fn prune(&self, state: &State) {
        let Ok(entries) = std::fs::read_dir(self.versions()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_str();
            if name != state.current.as_deref() && name != state.previous.as_deref() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

fn fetch_manifest(request: &Request<'_>) -> Result<Manifest> {
    let channel = request.channel;
    if !manifest::is_safe_name(channel) {
        return Err(Error::Other(format!("bad channel name {channel:?}")));
    }
    let data = request.source.fetch(
        &format!("{channel}/manifest.json"),
        manifest::MAX_MANIFEST_BYTES,
    )?;
    let signature = request.source.fetch(
        &format!("{channel}/manifest.json.sig"),
        manifest::MAX_SIGNATURE_BYTES,
    )?;
    let manifest = manifest::verify(&data, &signature, request.key)?;
    if manifest.channel != channel {
        return Err(Error::Manifest(format!(
            "it is for the {} channel, not {channel}",
            manifest.channel
        )));
    }
    Ok(manifest)
}

fn download(source: &dyn Source, artifact: &Artifact) -> Result<Vec<u8>> {
    let data = source.fetch(&artifact.url, artifact.size)?;
    if data.len() as u64 != artifact.size || sha256_hex(&data) != artifact.sha256 {
        return Err(Error::Mismatch(artifact.url.clone()));
    }
    Ok(data)
}

fn unpack(data: &[u8], old: Option<&[u8]>, file: &FileEntry) -> Result<Vec<u8>> {
    let out = delta::decompress(data, old, file.size)
        .context(|| format!("cannot unpack {}", file.path))?;
    if out.len() as u64 != file.size || sha256_hex(&out) != file.sha256 {
        return Err(Error::Mismatch(file.path.clone()));
    }
    Ok(out)
}

/// The content of `file`: kept from the old version, patched from it, or
/// downloaded whole.
pub(crate) fn obtain(
    source: &dyn Source,
    file: &FileEntry,
    old: Option<&Path>,
    log: &mut dyn FnMut(String),
) -> Result<Vec<u8>> {
    // An unreadable or missing old file only means a full download.
    if let Some(old) = old.and_then(|p| std::fs::read(p).ok()) {
        let have = sha256_hex(&old);
        if have == file.sha256 {
            return Ok(old);
        }
        if let Some(patch) = file.deltas.iter().find(|d| d.from == have) {
            let patched =
                download(source, &patch.artifact).and_then(|data| unpack(&data, Some(&old), file));
            match patched {
                Ok(out) => return Ok(out),
                Err(e) => log(format!(
                    "{}: delta failed ({e}), downloading whole",
                    file.path
                )),
            }
        }
    }
    unpack(&download(source, &file.full)?, None, file)
}

fn build_file(
    source: &dyn Source,
    file: &FileEntry,
    old: Option<&Path>,
    staging: &Path,
    log: &mut dyn FnMut(String),
) -> Result<()> {
    let old = old.map(|dir| dir.join(&file.path));
    let data = obtain(source, file, old.as_deref(), log)?;
    let path = staging.join(&file.path);
    let what = || format!("cannot write {}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context(what)?;
    }
    write_atomic(&path, &data)?;
    if file.executable {
        set_executable(&path)?;
    }
    // What is on the disk, not only what was in memory.
    if sha256_file(&path)? != file.sha256 {
        return Err(Error::Mismatch(file.path.clone()));
    }
    Ok(())
}

pub(crate) fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .context(|| format!("cannot make {} executable", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn remove_dir(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).context(|| format!("cannot delete {}", path.display()))
        }
        _ => Ok(()),
    }
}
