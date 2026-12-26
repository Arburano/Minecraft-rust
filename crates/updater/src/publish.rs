//! Building a release folder to upload: manifest, signature, compressed files
//! and deltas.
//!
//! ```text
//! <out>/<channel>/manifest.json(.sig)
//! <out>/files/<sha256>.zst
//! <out>/deltas/<from sha256>-<to sha256>.zst
//! ```
//!
//! Upload `files/` and `deltas/` first and the manifest last.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;

use crate::manifest::{self, Artifact, Delta, FORMAT, FileEntry, Manifest, Platform};
use crate::{Context as _, Error, Result, delta, from_hex, sha256_hex, write_atomic};

/// What to publish.
pub struct Release<'a> {
    /// The version folder as it will be installed (client, `mods/`, `builds/`).
    pub input: &'a Path,
    /// Folders of earlier releases to make deltas from.
    pub previous: &'a [PathBuf],
    /// The updater binary shipped with this release.
    pub updater: Option<&'a Path>,
    /// Version name.
    pub version: &'a str,
    /// `stable` or `beta`.
    pub channel: &'a str,
    /// Platform name ([`crate::platform`]).
    pub platform: &'a str,
    /// The release root to write into.
    pub out: &'a Path,
    /// The signing key.
    pub key: &'a SigningKey,
}

/// Reads a key file made by `make-release keygen` (64 hex digits).
pub fn read_key(path: &Path) -> Result<SigningKey> {
    let text =
        std::fs::read_to_string(path).context(|| format!("cannot read {}", path.display()))?;
    let seed = from_hex::<32>(&text)
        .ok_or_else(|| Error::Other(format!("{} is not a key file", path.display())))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Writes (or adds a platform to) the channel's release. The serial grows by
/// one with every call; platforms of the same version are kept.
pub fn publish(release: &Release<'_>) -> Result<Manifest> {
    for name in [release.channel, release.version] {
        if !manifest::is_safe_name(name) {
            return Err(Error::Other(format!("bad name {name:?}")));
        }
    }
    let channel_dir = release.out.join(release.channel);
    std::fs::create_dir_all(&channel_dir)
        .context(|| format!("cannot create {}", channel_dir.display()))?;
    let manifest_path = channel_dir.join("manifest.json");
    let signature_path = channel_dir.join("manifest.json.sig");
    let existing = if manifest_path.exists() {
        let data = std::fs::read(&manifest_path).context(|| "cannot read the manifest".into())?;
        let signature =
            std::fs::read(&signature_path).context(|| "cannot read the signature".into())?;
        Some(manifest::verify(
            &data,
            &signature,
            &release.key.verifying_key(),
        )?)
    } else {
        None
    };

    let mut files = Vec::new();
    for path in list_files(release.input)? {
        let exe = !path.contains('/') && (path == "client" || path == "client.exe");
        files.push(entry(release, &release.input.join(&path), &path, exe)?);
    }
    let updater = match release.updater {
        Some(source) => {
            let name = if release.platform.starts_with("windows-") {
                "updater.exe"
            } else {
                "updater"
            };
            Some(entry(release, source, name, true)?)
        }
        None => None,
    };

    let serial = existing.as_ref().map_or(1, |m| m.serial + 1);
    let mut platforms = existing
        .filter(|m| m.version == release.version)
        .map_or_else(BTreeMap::new, |m| m.platforms);
    platforms.insert(release.platform.to_owned(), Platform { files, updater });
    let manifest = Manifest {
        format: FORMAT,
        channel: release.channel.to_owned(),
        serial,
        version: release.version.to_owned(),
        platforms,
    };
    manifest.validate()?;
    let data = serde_json::to_vec_pretty(&manifest).map_err(|e| Error::Other(e.to_string()))?;
    write_atomic(
        &signature_path,
        manifest::sign(&data, release.key).as_bytes(),
    )?;
    write_atomic(&manifest_path, &data)?;
    Ok(manifest)
}

fn entry(release: &Release<'_>, source: &Path, path: &str, executable: bool) -> Result<FileEntry> {
    let data = std::fs::read(source).context(|| format!("cannot read {}", source.display()))?;
    let sha256 = sha256_hex(&data);
    let packed = delta::compress(&data, None).context(|| format!("cannot compress {path}"))?;
    let full = store(release.out, format!("files/{sha256}.zst"), &packed)?;
    let mut deltas = Vec::new();
    let mut seen = BTreeSet::new();
    for dir in release.previous {
        let Ok(old) = std::fs::read(dir.join(path)) else {
            continue;
        };
        let from = sha256_hex(&old);
        if from == sha256 || !seen.insert(from.clone()) {
            continue;
        }
        let patch = delta::compress(&data, Some(&old))
            .context(|| format!("cannot make a delta of {path}"))?;
        // A delta that saves nothing is not worth a second download path.
        if patch.len() < packed.len() {
            let artifact = store(release.out, format!("deltas/{from}-{sha256}.zst"), &patch)?;
            deltas.push(Delta { from, artifact });
        }
    }
    Ok(FileEntry {
        path: path.to_owned(),
        size: data.len() as u64,
        sha256,
        executable,
        full,
        deltas,
    })
}

fn store(out: &Path, url: String, data: &[u8]) -> Result<Artifact> {
    let path = out.join(&url);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .context(|| format!("cannot create {}", parent.display()))?;
    }
    write_atomic(&path, data)?;
    Ok(Artifact {
        url,
        size: data.len() as u64,
        sha256: sha256_hex(data),
    })
}

/// The files under `dir`, relative with `/`, sorted.
fn list_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
        let what = || format!("cannot read {}", dir.display());
        for entry in std::fs::read_dir(dir).context(what)? {
            let entry = entry.context(what)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|name| Error::Other(format!("{name:?} is not a usable file name")))?;
            let path = format!("{prefix}{name}");
            if !manifest::is_safe_name(&name) {
                return Err(Error::Other(format!("{path} is not a usable file name")));
            }
            if entry.file_type().context(what)?.is_dir() {
                walk(&entry.path(), &format!("{path}/"), out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out)?;
    out.sort();
    Ok(out)
}
