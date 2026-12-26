//! The canonical archive of a mod: the bytes that are hashed, signed,
//! transferred (zstd-compressed) and cached.
//!
//! ```text
//! "VXMOD" 0x01 | u32 count | count × (u16 path length, path, u32 size) | file bytes
//! ```
//!
//! Integers are little-endian; entries are sorted by path, so the same files
//! always give the same bytes. Decoding accepts only that form.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use protocol::{MAX_PACKAGE_PACKED, MAX_PACKAGE_RAW};
use sha2::{Digest, Sha256};
use world::modset::ModInfo;

use crate::{Error, io_error};

const MAGIC: &[u8; 6] = b"VXMOD\x01";
/// Most files in one package.
const MAX_FILES: usize = 4096;
/// Longest path inside a package.
const MAX_PATH: usize = 256;
/// Most folders and file names in one path.
const MAX_DEPTH: usize = 16;
/// Zstd level of the transferred form.
const LEVEL: i32 = 6;

/// Why a package is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackageError {
    /// More bytes or files than allowed.
    #[error("package too large: {0}")]
    TooLarge(String),
    /// A path that could leave the mod folder or is not portable.
    #[error("unsafe path in package: {0:?}")]
    Path(String),
    /// Not a canonical package.
    #[error("malformed package: {0}")]
    Malformed(&'static str),
    /// The bytes do not have the announced SHA-256 or size.
    #[error("the package does not match its announced hash")]
    Hash,
    /// The files do not fit the manifest entry.
    #[error("{0}")]
    Content(String),
}

/// A mod's files in canonical form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    files: BTreeMap<String, Vec<u8>>,
    raw: Vec<u8>,
}

/// One path segment that is the same, safe file name on every platform.
fn safe_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    !reserved
        && !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

fn safe_path(path: &str) -> bool {
    path.len() <= MAX_PATH && path.split('/').count() <= MAX_DEPTH && path.split('/').all(safe_name)
}

/// Safe paths, no two equal ignoring case, and no file that is also a folder.
fn check_paths<'a>(paths: impl Iterator<Item = &'a String>) -> Result<(), PackageError> {
    let mut seen = std::collections::BTreeSet::new();
    for p in paths {
        if !safe_path(p) || !seen.insert(p.to_ascii_lowercase()) {
            return Err(PackageError::Path(p.clone()));
        }
    }
    for p in &seen {
        for (i, _) in p.match_indices('/') {
            if seen.contains(&p[..i]) {
                return Err(PackageError::Path(p.clone()));
            }
        }
    }
    Ok(())
}

impl Package {
    /// A package of these files (`/`-separated relative paths).
    pub fn new(files: BTreeMap<String, Vec<u8>>) -> Result<Self, PackageError> {
        if files.len() > MAX_FILES {
            return Err(PackageError::TooLarge(format!("{} files", files.len())));
        }
        check_paths(files.keys())?;
        let size: u64 = files
            .iter()
            .map(|(p, d)| (p.len() + d.len() + 6) as u64)
            .sum::<u64>()
            + 10;
        if size > u64::from(MAX_PACKAGE_RAW) {
            return Err(PackageError::TooLarge(format!("{size} bytes")));
        }
        let mut raw = Vec::with_capacity(size as usize);
        raw.extend_from_slice(MAGIC);
        raw.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (path, data) in &files {
            raw.extend_from_slice(&(path.len() as u16).to_le_bytes());
            raw.extend_from_slice(path.as_bytes());
            raw.extend_from_slice(&(data.len() as u32).to_le_bytes());
        }
        for data in files.values() {
            raw.extend_from_slice(data);
        }
        Ok(Self { files, raw })
    }

    /// Reads an uncompressed package.
    pub fn parse(raw: &[u8]) -> Result<Self, PackageError> {
        const SHORT: PackageError = PackageError::Malformed("truncated");
        if raw.len() > MAX_PACKAGE_RAW as usize {
            return Err(PackageError::TooLarge(format!("{} bytes", raw.len())));
        }
        let mut rest = raw;
        let take = |rest: &mut &[u8], n: usize| -> Result<Vec<u8>, PackageError> {
            let (head, tail) = rest.split_at_checked(n).ok_or(SHORT)?;
            *rest = tail;
            Ok(head.to_vec())
        };
        let number = |rest: &mut &[u8], n: usize| -> Result<usize, PackageError> {
            let mut b = [0u8; 4];
            b[..n].copy_from_slice(&take(rest, n)?);
            Ok(u32::from_le_bytes(b) as usize)
        };
        if take(&mut rest, MAGIC.len())? != MAGIC {
            return Err(PackageError::Malformed("not a mod package"));
        }
        let count = number(&mut rest, 4)?;
        if count > MAX_FILES {
            return Err(PackageError::TooLarge(format!("{count} files")));
        }
        let mut index: Vec<(String, usize)> = Vec::with_capacity(count);
        for _ in 0..count {
            let len = number(&mut rest, 2)?;
            let path = String::from_utf8(take(&mut rest, len)?)
                .map_err(|_| PackageError::Malformed("path is not UTF-8"))?;
            if !safe_path(&path) {
                return Err(PackageError::Path(path));
            }
            if index.last().is_some_and(|(last, _)| *last >= path) {
                return Err(PackageError::Malformed("paths are not sorted"));
            }
            let size = number(&mut rest, 4)?;
            index.push((path, size));
        }
        check_paths(index.iter().map(|(p, _)| p))?;
        let mut files = BTreeMap::new();
        for (path, size) in index {
            files.insert(path, take(&mut rest, size)?);
        }
        if !rest.is_empty() {
            return Err(PackageError::Malformed("trailing bytes"));
        }
        Ok(Self {
            files,
            raw: raw.to_vec(),
        })
    }

    /// Decompresses a transferred package, never more than `raw_size` bytes,
    /// and checks its size and SHA-256 before looking at its content.
    pub fn unpack(packed: &[u8], sha256: &[u8; 32], raw_size: u32) -> Result<Self, PackageError> {
        if packed.len() > MAX_PACKAGE_PACKED as usize || raw_size > MAX_PACKAGE_RAW {
            return Err(PackageError::TooLarge(format!("{raw_size} bytes")));
        }
        let mut raw = Vec::new();
        zstd::stream::read::Decoder::new(packed)
            .and_then(|d| d.take(u64::from(raw_size) + 1).read_to_end(&mut raw))
            .map_err(|_| PackageError::Malformed("bad compression"))?;
        if raw.len() != raw_size as usize || <[u8; 32]>::from(Sha256::digest(&raw)) != *sha256 {
            return Err(PackageError::Hash);
        }
        Self::parse(&raw)
    }

    /// The compressed form for the transfer.
    pub fn pack(&self) -> Result<Vec<u8>, Error> {
        zstd::stream::encode_all(self.raw.as_slice(), LEVEL)
            .map_err(|e| Error::Io(format!("compression: {e}")))
    }

    /// SHA-256 of the uncompressed package: its address in the cache.
    #[must_use]
    pub fn sha256(&self) -> [u8; 32] {
        Sha256::digest(&self.raw).into()
    }

    /// Size of the uncompressed package.
    #[must_use]
    pub fn raw_size(&self) -> u32 {
        self.raw.len() as u32
    }

    /// The files by path.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// Writes the files into `dir`, which must not exist yet.
    pub fn write_to(&self, dir: &Path) -> Result<(), Error> {
        std::fs::create_dir(dir).map_err(|e| io_error(dir, &e))?;
        for (path, data) in &self.files {
            let target: PathBuf = std::iter::once(dir.as_os_str())
                .chain(path.split('/').map(std::ffi::OsStr::new))
                .collect();
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| io_error(parent, &e))?;
            }
            std::fs::write(&target, data).map_err(|e| io_error(&target, &e))?;
        }
        Ok(())
    }

    /// Every file under `dir`, exactly (the cache check). Links are refused.
    pub fn read_dir(dir: &Path) -> Result<Self, Error> {
        let mut files = BTreeMap::new();
        let mut budget = Budget::default();
        walk(dir, "", false, &mut budget, &mut files)?;
        Ok(Self::new(files)?)
    }
}

/// Bounds what reading a folder may load.
#[derive(Default)]
struct Budget {
    files: usize,
    bytes: u64,
}

fn read_file(
    path: &Path,
    name: String,
    budget: &mut Budget,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), Error> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| io_error(path, &e))?;
    if !meta.is_file() {
        return Err(PackageError::Path(name).into());
    }
    budget.files += 1;
    budget.bytes += meta.len();
    if budget.files > MAX_FILES || budget.bytes > u64::from(MAX_PACKAGE_RAW) {
        return Err(PackageError::TooLarge(path.display().to_string()).into());
    }
    out.insert(name, std::fs::read(path).map_err(|e| io_error(path, &e))?);
    Ok(())
}

fn walk(
    dir: &Path,
    prefix: &str,
    skip_hidden: bool,
    budget: &mut Budget,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), Error> {
    for entry in std::fs::read_dir(dir).map_err(|e| io_error(dir, &e))? {
        let entry = entry.map_err(|e| io_error(dir, &e))?;
        let path = entry.path();
        let Ok(name) = entry.file_name().into_string() else {
            return Err(PackageError::Path(path.display().to_string()).into());
        };
        if skip_hidden && name.starts_with('.') {
            continue;
        }
        let name = format!("{prefix}{name}");
        let kind = entry.file_type().map_err(|e| io_error(&path, &e))?;
        if kind.is_dir() {
            if name.split('/').count() >= MAX_DEPTH {
                return Err(PackageError::Path(name).into());
            }
            walk(&path, &format!("{name}/"), skip_hidden, budget, out)?;
        } else {
            read_file(&path, name, budget, out)?;
        }
    }
    Ok(())
}

/// What a client gets of an installed mod: `mod.toml`, `data/`, `assets/` and
/// the client component. The server component, sources, `mod.sig` and hidden
/// files stay on the server.
pub fn client_package(info: &ModInfo) -> Result<Package, Error> {
    let mut files = BTreeMap::new();
    let mut budget = Budget::default();
    read_file(
        &info.dir.join("mod.toml"),
        "mod.toml".into(),
        &mut budget,
        &mut files,
    )?;
    for folder in ["data", "assets"] {
        let path = info.dir.join(folder);
        if path.is_dir() {
            walk(&path, &format!("{folder}/"), true, &mut budget, &mut files)?;
        }
    }
    // The manifest check has already kept the paths inside the mod folder.
    if let Some(server) = &info.code.server {
        files.remove(server);
    }
    if let Some(client) = &info.code.client {
        read_file(
            &info.dir.join(client),
            client.clone(),
            &mut budget,
            &mut files,
        )?;
    }
    Ok(Package::new(files)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
        list.iter()
            .map(|(p, d)| ((*p).to_owned(), d.to_vec()))
            .collect()
    }

    /// A package written by hand, without the checks of [`Package::new`].
    fn hostile(entries: &[(&str, u32)], data: &[u8]) -> Vec<u8> {
        let mut raw = MAGIC.to_vec();
        raw.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (path, size) in entries {
            raw.extend_from_slice(&(path.len() as u16).to_le_bytes());
            raw.extend_from_slice(path.as_bytes());
            raw.extend_from_slice(&size.to_le_bytes());
        }
        raw.extend_from_slice(data);
        raw
    }

    #[test]
    fn round_trips() {
        let p = Package::new(files(&[("mod.toml", b"x"), ("data/a.toml", b"yy")])).expect("new");
        let back = Package::unpack(&p.pack().expect("pack"), &p.sha256(), p.raw_size());
        assert_eq!(back.expect("unpack"), p);
    }

    #[test]
    fn wrong_hash_or_size_is_refused() {
        let p = Package::new(files(&[("mod.toml", b"x")])).expect("new");
        let packed = p.pack().expect("pack");
        let mut hash = p.sha256();
        hash[0] ^= 1;
        assert_eq!(
            Package::unpack(&packed, &hash, p.raw_size()),
            Err(PackageError::Hash)
        );
        // More bytes than announced: decompression stops at the size.
        assert_eq!(
            Package::unpack(&packed, &p.sha256(), p.raw_size() - 1),
            Err(PackageError::Hash)
        );
    }

    #[test]
    fn oversized_is_refused() {
        let big = vec![0u8; MAX_PACKAGE_RAW as usize];
        assert!(matches!(
            Package::new(files(&[("data/a", &big)])),
            Err(PackageError::TooLarge(_))
        ));
        assert!(matches!(
            Package::unpack(&[], &[0; 32], MAX_PACKAGE_RAW + 1),
            Err(PackageError::TooLarge(_))
        ));
        // A file that claims more than the archive holds.
        assert!(matches!(
            Package::parse(&hostile(&[("a", u32::MAX)], b"x")),
            Err(PackageError::Malformed(_))
        ));
    }

    #[test]
    fn path_escaping_archives_are_refused() {
        for bad in [
            "../evil",
            "data/../../evil",
            "/etc/passwd",
            "data//a",
            "data\\..\\a",
            "C:/a",
            "data/.hidden",
            "data/a.",
            "data/con.toml",
            "data/a b",
        ] {
            assert_eq!(
                Package::parse(&hostile(&[(bad, 1)], b"x")),
                Err(PackageError::Path(bad.into())),
                "{bad}"
            );
        }
        // Names that collide on a case-insensitive file system, or a file
        // that is also a folder.
        assert!(matches!(
            Package::parse(&hostile(&[("A", 0), ("a", 0)], b"")),
            Err(PackageError::Path(_))
        ));
        assert!(matches!(
            Package::parse(&hostile(&[("a", 0), ("a/b", 0)], b"")),
            Err(PackageError::Path(_))
        ));
    }

    #[test]
    fn only_the_canonical_form_is_accepted() {
        for raw in [
            hostile(&[("b", 0), ("a", 0)], b""),
            hostile(&[("a", 0), ("a", 0)], b""),
            hostile(&[("a", 0)], b"trailing"),
            b"PK\x03\x04".to_vec(),
        ] {
            assert!(matches!(
                Package::parse(&raw),
                Err(PackageError::Malformed(_))
            ));
        }
    }
}
