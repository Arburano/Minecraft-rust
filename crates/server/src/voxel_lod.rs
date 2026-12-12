//! Voxel LOD sections on the server (T1-59 part 2, ADR-0023,
//! `docs/architecture/lod.md`, "Voxel LOD sections").
//!
//! One low-priority thread owns a [`Pyramid`] per dimension. The worlds
//! hand it every column that arrives (loaded or generated) and every edited
//! column; it keeps levels 1–4 current and the encoding of every *complete*
//! section (all columns under it arrived, ADR-0023 decision 6) ready to
//! serve. The world thread never waits for it: feeding is a channel send.
//!
//! Not yet (next steps of T1-59): the wire message (`ChunkStream::
//! LodSection`, protocol 12, zstd and the emitter list), generating the
//! rings ahead in the background, `lod_voxels/` on disk and the memory
//! limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crossbeam_channel::{Receiver, Sender};
use lod::pyramid::{Pyramid, SectionKey};
use lod::voxel::{ClassTable, MipRule, VoxelClass};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, Registry, Section};

/// A served section: dimension, level (1–4), section position.
pub type VoxelKey = (u8, u8, SectionKey);

/// The classes the mip rule needs, from the registry: air, blended
/// (translucent layer: water), cut-out (other non-opaque blocks), opaque.
#[must_use]
pub fn class_table(registry: &Registry) -> ClassTable {
    ClassTable::from_fn(registry.len(), |s| {
        if s == BlockStateId::AIR {
            return VoxelClass::Air;
        }
        let p = registry.props(s);
        if p.opaque {
            VoxelClass::Opaque
        } else if p.render_layer == RenderLayer::Translucent {
            VoxelClass::Blended
        } else {
            VoxelClass::Cutout
        }
    })
}

enum Feed {
    /// Columns that arrived or changed: their sections, bottom first.
    Columns(u8, Vec<(ColumnPos, Vec<Section>)>),
    /// Answers once everything sent before it is in (tests, shutdown).
    Flush(Sender<()>),
}

#[derive(Default)]
struct Shared {
    /// `Section::encode` of every complete non-air section.
    encoded: HashMap<VoxelKey, Arc<[u8]>>,
    /// Complete sections whose contents changed, for `LodChanged`.
    changed: Vec<VoxelKey>,
}

/// Keeps the voxel LOD pyramids of every dimension.
pub struct VoxelLodService {
    feed: Sender<Feed>,
    shared: Arc<Mutex<Shared>>,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl VoxelLodService {
    /// Starts the thread for `dimensions`, classing states with `registry`.
    #[must_use]
    pub fn start(registry: &Registry, dimensions: &[u8]) -> Arc<Self> {
        let (feed, rx) = crossbeam_channel::unbounded();
        let shared: Arc<Mutex<Shared>> = Arc::default();
        let table = class_table(registry);
        let pyramids: HashMap<u8, Pyramid> = dimensions
            .iter()
            .map(|&d| (d, Pyramid::new(MipRule::PROPOSED, table.clone())))
            .collect();
        let s = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("voxel-lod".into())
            .spawn(move || {
                let _ = thread_priority::set_current_thread_priority(
                    thread_priority::ThreadPriority::Min,
                );
                run(&rx, &s, pyramids);
            });
        Arc::new(Self { feed, shared })
    }

    /// Columns of `dimension` that arrived (loaded or generated) or were
    /// edited, with their current sections.
    pub fn columns(&self, dimension: u8, columns: Vec<(ColumnPos, Vec<Section>)>) {
        if !columns.is_empty() {
            let _ = self.feed.send(Feed::Columns(dimension, columns));
        }
    }

    /// Waits until everything fed so far is in the pyramids.
    pub fn flush(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        if self.feed.send(Feed::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// The encoding of a complete section, `None` while it is incomplete or
    /// all air.
    #[must_use]
    pub fn section(&self, key: VoxelKey) -> Option<Arc<[u8]>> {
        lock(&self.shared).encoded.get(&key).cloned()
    }

    /// Complete sections that changed since the last call.
    pub fn take_changed(&self) -> Vec<VoxelKey> {
        std::mem::take(&mut lock(&self.shared).changed)
    }

    /// Complete non-air sections and their encoded bytes.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        let s = lock(&self.shared);
        (s.encoded.len(), s.encoded.values().map(|b| b.len()).sum())
    }
}

fn run(rx: &Receiver<Feed>, shared: &Mutex<Shared>, mut pyramids: HashMap<u8, Pyramid>) {
    while let Ok(first) = rx.recv() {
        // Everything queued goes in as one batch per dimension: each
        // ancestor is packed once per batch (`Pyramid::insert_columns`).
        let mut batches: HashMap<u8, Vec<(ColumnPos, Vec<Section>)>> = HashMap::new();
        let mut flushes = Vec::new();
        for f in std::iter::once(first).chain(rx.try_iter()) {
            match f {
                Feed::Columns(d, mut cols) => batches.entry(d).or_default().append(&mut cols),
                Feed::Flush(tx) => flushes.push(tx),
            }
        }
        for (d, cols) in batches {
            let Some(p) = pyramids.get_mut(&d) else {
                continue;
            };
            p.insert_columns(cols.iter().map(|(pos, s)| (*pos, s.as_slice())));
            publish(d, p, shared);
        }
        for tx in flushes {
            let _ = tx.send(());
        }
    }
}

/// Re-encodes the changed sections and those a batch made complete.
fn publish(dimension: u8, p: &mut Pyramid, shared: &Mutex<Shared>) {
    let changed = p.take_changed();
    let mut out: Vec<(VoxelKey, Option<Arc<[u8]>>)> = Vec::with_capacity(changed.len());
    let mut buf = Vec::new();
    for (level, key) in changed {
        if !p.complete(level, key) {
            continue;
        }
        let bytes = p.section(level, key).map(|s| {
            buf.clear();
            s.encode(&mut buf);
            Arc::<[u8]>::from(buf.as_slice())
        });
        out.push(((dimension, level, key), bytes));
    }
    // Sections that were built before their last column arrived become
    // complete without changing: publish those too.
    for (level, key) in p.newly_complete() {
        let k = (dimension, level, key);
        if out.iter().any(|(o, _)| *o == k) {
            continue;
        }
        let bytes = p.section(level, key).map(|s| {
            buf.clear();
            s.encode(&mut buf);
            Arc::<[u8]>::from(buf.as_slice())
        });
        out.push((k, bytes));
    }
    if out.is_empty() {
        return;
    }
    let mut s = lock(shared);
    for (k, bytes) in out {
        match bytes {
            Some(b) => {
                s.encoded.insert(k, b);
            }
            None => {
                s.encoded.remove(&k);
            }
        }
        s.changed.push(k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::SECTION_VOLUME;

    fn registry() -> Registry {
        world::modset::source_build("classic")
            .expect("build")
            .registry_builder()
            .expect("blocks")
            .build()
            .expect("registry")
    }

    /// A flat column: stone below y 40 (sections counted from the bottom).
    fn column(registry: &Registry) -> Vec<Section> {
        let stone = (1..u16::try_from(registry.len()).unwrap_or(1))
            .map(BlockStateId)
            .find(|&s| registry.props(s).opaque)
            .expect("an opaque block");
        let g = Box::new([stone; SECTION_VOLUME]);
        let full = Section::from_blocks(&g);
        let mut half = Box::new([BlockStateId::AIR; SECTION_VOLUME]);
        half[..SECTION_VOLUME / 2].copy_from_slice(&g[..SECTION_VOLUME / 2]);
        vec![
            full.clone(),
            full,
            Section::from_blocks(&half),
            Section::new(),
        ]
    }

    #[test]
    fn sections_are_served_once_complete_and_edits_are_reported() {
        let reg = registry();
        let lod = VoxelLodService::start(&reg, &[0]);
        let cols = column(&reg);
        let at = |x, z| (ColumnPos { x, z }, cols.clone());
        lod.columns(0, vec![at(0, 0), at(1, 0), at(0, 1)]);
        lod.flush();
        assert_eq!(lod.section((0, 1, (0, 0, 0))), None, "3 of 4 columns");
        assert!(lod.take_changed().is_empty());
        lod.columns(0, vec![at(1, 1)]);
        lod.flush();
        let bytes = lod.section((0, 1, (0, 0, 0))).expect("complete level 1");
        let (s, _) = Section::decode(&bytes).expect("decodes");
        assert!(!s.all_air());
        assert_eq!(lod.section((0, 2, (0, 0, 0))), None, "level 2 needs 16");
        let changed = lod.take_changed();
        assert!(changed.contains(&(0, 1, (0, 0, 0))), "{changed:?}");
        assert!(changed.contains(&(0, 1, (0, 1, 0))), "{changed:?}");
        // An edit: column (1, 1) cleared.
        lod.columns(0, vec![(ColumnPos { x: 1, z: 1 }, vec![Section::new(); 4])]);
        lod.flush();
        assert!(lod.take_changed().contains(&(0, 1, (0, 0, 0))));
        assert!(lod.section((0, 1, (0, 0, 0))).is_some(), "3 columns left");
        // An unknown dimension is ignored.
        lod.columns(7, vec![at(5, 5)]);
        lod.flush();
        assert!(lod.take_changed().is_empty());
        let (n, bytes) = lod.stats();
        assert!(n >= 2 && bytes > 0);
    }
}
