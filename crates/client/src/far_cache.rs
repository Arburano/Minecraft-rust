//! A disk cache of far-LOD tiles on the client (T1-60, `lod.md`).
//!
//! Every tile received from the server is written to disk (by the worker
//! that meshes it). When the far view needs a tile it has not shown, a
//! worker reads it back, so a return visit shows the far view at once
//! instead of after a round trip per tile. **The cache never replaces the
//! server:** the tile is still requested as before, and the server's copy
//! replaces the cached one when it arrives. So an edit made while the player
//! was away (another player on a server) is at worst shown for the moment
//! until the refresh, never kept.
//!
//! **Layout.** One folder per world and dimension: single-player under the
//! world folder (`lod_cache/dim<N>`), servers under the data folder
//! (`servers/<address>/lod_cache/dim<N>`). One file per tile,
//! `<level>_<x>_<z>.tile`: magic, format version, the fingerprint of the
//! block registry (tiles hold numeric state ids: another mod set or order
//! makes them meaningless), the key, then zstd of the heights and blocks.
//! A file that does not match is ignored and rewritten on the next arrival.
//!
//! **Size.** [`prune`] deletes the least recently used files (by
//! modification time; a read touches the file) above a size limit; the
//! session runs it on a background thread when it opens.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use lod::{LodTile, TileKey};

const MAGIC: &[u8; 4] = b"VXLC";
const VERSION: u16 = 1;
/// Header: magic, version, fingerprint, level, x, z.
const HEADER: usize = 4 + 2 + 8 + 1 + 4 + 4;

/// Default size limit of one world's cache.
pub const DEFAULT_LIMIT_BYTES: u64 = 256 << 20;

/// The cache of one world and dimension.
#[derive(Clone, Debug)]
pub struct FarCache {
    dir: PathBuf,
    fingerprint: u64,
}

/// FNV-1a over the registry's state names in id order: changes whenever an
/// id would mean another state.
#[must_use]
pub fn fingerprint(registry: &world::Registry) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for name in registry.id_table().names {
        for b in name.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

impl FarCache {
    /// The cache in `dir` for tiles whose states follow `fingerprint`.
    #[must_use]
    pub fn new(dir: PathBuf, fingerprint: u64) -> Self {
        Self { dir, fingerprint }
    }

    /// The folder.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, key: TileKey) -> PathBuf {
        self.dir
            .join(format!("{}_{}_{}.tile", key.level, key.x, key.z))
    }

    /// Writes `tile`. Errors are returned for tests; callers may ignore
    /// them (a missing cache entry only means a round trip).
    pub fn store(&self, tile: &LodTile) -> std::io::Result<()> {
        let mut raw = Vec::with_capacity(tile.heights.len() * 2 + tile.blocks.len() * 2);
        for h in &tile.heights {
            raw.extend_from_slice(&h.to_le_bytes());
        }
        for b in &tile.blocks {
            raw.extend_from_slice(&b.to_le_bytes());
        }
        let packed = zstd::bulk::compress(&raw, 3)?;
        let mut out = Vec::with_capacity(HEADER + packed.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&self.fingerprint.to_le_bytes());
        out.push(tile.key.level);
        out.extend_from_slice(&tile.key.x.to_le_bytes());
        out.extend_from_slice(&tile.key.z.to_le_bytes());
        out.extend_from_slice(&packed);
        std::fs::create_dir_all(&self.dir)?;
        // Write then rename: a crash never leaves half a file under the name.
        let path = self.path(tile.key);
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &out)?;
        std::fs::rename(&tmp, &path)
    }

    /// Reads a tile, or `None` when it is missing, damaged, of another
    /// registry or another format. A hit marks the file as recently used.
    #[must_use]
    pub fn load(&self, key: TileKey) -> Option<LodTile> {
        let path = self.path(key);
        let bytes = std::fs::read(&path).ok()?;
        let tile = self.decode(key, &bytes)?;
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        Some(tile)
    }

    fn decode(&self, key: TileKey, bytes: &[u8]) -> Option<LodTile> {
        let header = bytes.get(..HEADER)?;
        let u16_at = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]);
        let i32_at = |i: usize| i32::from_le_bytes(header[i..i + 4].try_into().unwrap_or([0; 4]));
        let fp = u64::from_le_bytes(header[6..14].try_into().ok()?);
        if &header[..4] != MAGIC
            || u16_at(4) != VERSION
            || fp != self.fingerprint
            || header[14] != key.level
            || i32_at(15) != key.x
            || i32_at(19) != key.z
        {
            return None;
        }
        let n = lod::TILE_SAMPLES * lod::TILE_SAMPLES;
        let raw = zstd::bulk::decompress(&bytes[HEADER..], n * 4).ok()?;
        if raw.len() != n * 4 {
            return None;
        }
        let (h, b) = raw.split_at(n * 2);
        let tile = LodTile {
            key,
            heights: h
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect(),
            blocks: b
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect(),
        };
        tile.is_complete().then_some(tile)
    }
}

/// Deletes the least recently used tile files under `root` (all worlds'
/// dimensions below it) until they take at most `limit` bytes. Returns the
/// bytes kept and deleted.
pub fn prune(root: &Path, limit: u64) -> (u64, u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            let path = e.path();
            if meta.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "tile" || x == "tmp") {
                let at = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.push((at, meta.len(), path));
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let mut deleted = 0;
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= limit {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            deleted += len;
        }
    }
    (total, deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("far-cache-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn round_trip_and_mismatches_are_misses() {
        let dir = temp("rt");
        let cache = FarCache::new(dir.join("dim0"), 42);
        let key = TileKey {
            level: 2,
            x: -3,
            z: 7,
        };
        let tile = LodTile::sample(key, |x, z| ((x + z) as i16, (x & 7) as u16));
        assert!(cache.load(key).is_none(), "empty");
        cache.store(&tile).expect("store");
        assert_eq!(cache.load(key), Some(tile.clone()));
        // Another registry: a miss.
        assert!(FarCache::new(dir.join("dim0"), 43).load(key).is_none());
        // A damaged file: a miss, and the next store rewrites it.
        let path = cache.path(key);
        std::fs::write(&path, b"VXLC garbage").expect("write");
        assert!(cache.load(key).is_none());
        cache.store(&tile).expect("store");
        assert!(cache.load(key).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prune_keeps_the_most_recently_used() {
        let dir = temp("prune");
        let cache = FarCache::new(dir.join("dim0"), 1);
        let keys: Vec<TileKey> = (0..6)
            .map(|i| TileKey {
                level: 1,
                x: i,
                z: 0,
            })
            .collect();
        for (i, k) in keys.iter().enumerate() {
            // Different samples per tile, so the files are not all alike.
            let tile = LodTile::sample(*k, |x, z| {
                ((x * 31 + z * 17 + i as i32) as i16, (x ^ z) as u16)
            });
            cache.store(&tile).expect("store");
            // Distinct, increasing times without sleeping.
            let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000 + i as u64);
            let f = std::fs::File::options()
                .write(true)
                .open(cache.path(*k))
                .expect("open");
            f.set_modified(t).expect("mtime");
        }
        let size = std::fs::metadata(cache.path(keys[0])).expect("meta").len();
        // Room for about three files: the three oldest go.
        let (kept, deleted) = prune(&dir, size * 3 + size / 2);
        assert!(deleted > 0 && kept <= size * 4);
        assert!(cache.load(keys[0]).is_none(), "oldest deleted");
        assert!(cache.load(keys[5]).is_some(), "newest kept");
        let _ = std::fs::remove_dir_all(dir);
    }
}
