//! Voxel LOD sections on the server (T1-59 part 2, ADR-0023,
//! `docs/architecture/lod.md`, "Voxel LOD sections").
//!
//! One low-priority thread owns a [`Pyramid`] per dimension. The worlds
//! hand it every column that arrives (loaded or generated) and every edited
//! column; it keeps levels 1–4 current and the encoding of every *complete*
//! section (all columns under it arrived, ADR-0023 decision 6) ready to
//! serve. The world thread never waits for it: feeding is a channel send.
//!
//! Each served section is kept as its ready wire message
//! (`ChunkStream::LodSection`, protocol 12): zstd of the section encoding
//! and the emitter list (ADR-0023 decision 3: every voxel whose blocks hold
//! a light emitter, with the strongest emission, so far torches glow
//! although the mip rule drops the torch itself). Every player is served
//! the same bytes.
//!
//! Not yet (next steps of T1-59): generating the rings ahead in the
//! background, `lod_voxels/` on disk and the memory limit.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crossbeam_channel::{Receiver, Sender};
use lod::pyramid::{Pyramid, SectionKey};
use lod::voxel::{ClassTable, MAX_VOXEL_LEVEL, MipRule, VoxelClass};
use protocol::{ChunkStream, LodEmitter, LodSectionKey, LodSectionPayload, Message};
use world::registry::RenderLayer;
use world::{BlockStateId, ColumnPos, Registry, Section};

/// A served section: dimension, level (1–4), section position.
pub type VoxelKey = (u8, u8, SectionKey);

/// A section of one dimension: level (1–4) and position.
type LevelKey = (u8, SectionKey);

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
    /// The `ChunkStream::LodSection` message of every complete section
    /// that holds a block or an emitter.
    encoded: HashMap<VoxelKey, Arc<[u8]>>,
    /// Complete sections whose contents changed, per dimension, for
    /// `LodSectionsChanged`.
    changed: HashMap<u8, Vec<(u8, SectionKey)>>,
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
        let emission: Vec<u8> = (0..registry.len())
            .map(|i| u16::try_from(i).map_or(0, |i| registry.props(BlockStateId(i)).light_emission))
            .collect();
        let pyramids: HashMap<u8, Dimension> = dimensions
            .iter()
            .map(|&d| {
                (
                    d,
                    Dimension {
                        pyramid: Pyramid::new(MipRule::PROPOSED, table.clone()),
                        emitters: Emitters::default(),
                    },
                )
            })
            .collect();
        let s = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name("voxel-lod".into())
            .spawn(move || {
                let _ = thread_priority::set_current_thread_priority(
                    thread_priority::ThreadPriority::Min,
                );
                run(&rx, &s, pyramids, &emission);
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

    /// The encoded `ChunkStream::LodSection` message of a complete
    /// section, `None` while it is incomplete or holds neither a block nor
    /// an emitter.
    #[must_use]
    pub fn section(&self, key: VoxelKey) -> Option<Arc<[u8]>> {
        lock(&self.shared).encoded.get(&key).cloned()
    }

    /// Sections of `dimension` that started being served, changed, or
    /// stopped being served since the last call: level and position.
    pub fn take_changed(&self, dimension: u8) -> Vec<(u8, SectionKey)> {
        let v = lock(&self.shared)
            .changed
            .remove(&dimension)
            .unwrap_or_default();
        let mut seen = HashSet::with_capacity(v.len());
        v.into_iter().filter(|k| seen.insert(*k)).collect()
    }

    /// Served sections and their message bytes.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        let s = lock(&self.shared);
        (s.encoded.len(), s.encoded.values().map(|b| b.len()).sum())
    }
}

/// Columns per side of a level-4 footprint (one level-4 section column:
/// 256 × 256 blocks).
pub const FOOTPRINT_COLUMNS: i32 = 1 << MAX_VOXEL_LEVEL;

/// The level-4 footprints to generate ahead around `center` (a column), in
/// footprint coordinates, nearest first (ADR-0023 decision 6): square rings
/// of footprints out to every footprint that reaches within `radius`
/// columns (Chebyshev) of `center`. Generating whole footprints in this
/// order completes sections of every level as early as possible (a level-4
/// section needs all 16 × 16 columns under it).
#[must_use]
pub fn ahead_footprints(center: ColumnPos, radius: i32) -> Vec<(i32, i32)> {
    let f = |v: i32| v.div_euclid(FOOTPRINT_COLUMNS);
    let (cx, cz) = (f(center.x), f(center.z));
    let r = radius.max(0);
    let (x0, x1) = (f(center.x - r), f(center.x + r));
    let (z0, z1) = (f(center.z - r), f(center.z + r));
    let rings = (cx - x0).max(x1 - cx).max(cz - z0).max(z1 - cz);
    let mut out = Vec::new();
    for ring in 0..=rings {
        for x in cx - ring..=cx + ring {
            for z in cz - ring..=cz + ring {
                if (x - cx).abs().max((z - cz).abs()) == ring
                    && (x0..=x1).contains(&x)
                    && (z0..=z1).contains(&z)
                {
                    out.push((x, z));
                }
            }
        }
    }
    out
}

/// The columns of one level-4 footprint, nearest to `center` first.
#[must_use]
pub fn footprint_columns((fx, fz): (i32, i32), center: ColumnPos) -> Vec<ColumnPos> {
    let mut out: Vec<ColumnPos> = (0..FOOTPRINT_COLUMNS * FOOTPRINT_COLUMNS)
        .map(|i| ColumnPos {
            x: fx * FOOTPRINT_COLUMNS + i % FOOTPRINT_COLUMNS,
            z: fz * FOOTPRINT_COLUMNS + i / FOOTPRINT_COLUMNS,
        })
        .collect();
    out.sort_by_key(|c| (c.x - center.x).abs().max((c.z - center.z).abs()));
    out
}

/// One dimension on the thread: its pyramid and its emitter index.
struct Dimension {
    pyramid: Pyramid,
    emitters: Emitters,
}

/// A block that emits light: x, z in its column, y from the world bottom,
/// and its emission.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Emitter {
    x: u8,
    y: i32,
    z: u8,
    light: u8,
}

/// Where the light emitters are (ADR-0023 decision 3). Kept apart from the
/// pyramid: a voxel takes the *strongest* emission of all its blocks, which
/// the mip rule (one representative state) does not keep.
#[derive(Default)]
struct Emitters {
    /// The emitting blocks of every column that has some.
    columns: HashMap<ColumnPos, Vec<Emitter>>,
    /// Per level and section column (level, x, z): the emitters of each
    /// section y, voxels in ascending order.
    sections: HashMap<(u8, i32, i32), BTreeMap<i32, Vec<LodEmitter>>>,
}

impl Emitters {
    /// The emitters of one section (empty when it has none).
    fn of(&self, level: u8, (x, y, z): SectionKey) -> &[LodEmitter] {
        self.sections
            .get(&(level, x, z))
            .and_then(|m| m.get(&y))
            .map_or(&[], Vec::as_slice)
    }

    /// Takes in changed columns; returns the sections whose emitter list
    /// changed.
    fn update(
        &mut self,
        columns: &[(ColumnPos, Vec<Section>)],
        emission: &[u8],
    ) -> Vec<(u8, SectionKey)> {
        let mut footprints: HashSet<(u8, i32, i32)> = HashSet::new();
        for (pos, sections) in columns {
            let found = column_emitters(sections, emission);
            let old = self.columns.get(pos).map_or(&[][..], Vec::as_slice);
            if found == old {
                continue;
            }
            if found.is_empty() {
                self.columns.remove(pos);
            } else {
                self.columns.insert(*pos, found);
            }
            for level in 1..=MAX_VOXEL_LEVEL {
                footprints.insert((level, pos.x >> level, pos.z >> level));
            }
        }
        let mut changed = Vec::new();
        for (level, fx, fz) in footprints {
            let new = self.footprint(level, fx, fz);
            let old = self.sections.remove(&(level, fx, fz)).unwrap_or_default();
            for y in old.keys().chain(new.keys()) {
                if old.get(y) != new.get(y) && !changed.contains(&(level, (fx, *y, fz))) {
                    changed.push((level, (fx, *y, fz)));
                }
            }
            if !new.is_empty() {
                self.sections.insert((level, fx, fz), new);
            }
        }
        changed
    }

    /// The emitters of every section in one section column of `level`,
    /// from the columns under it.
    fn footprint(&self, level: u8, fx: i32, fz: i32) -> BTreeMap<i32, Vec<LodEmitter>> {
        let side = 1i32 << level;
        let mut voxels: BTreeMap<i32, BTreeMap<u16, u8>> = BTreeMap::new();
        for cx in fx * side..(fx + 1) * side {
            for cz in fz * side..(fz + 1) * side {
                let Some(list) = self.columns.get(&ColumnPos { x: cx, z: cz }) else {
                    continue;
                };
                for e in list {
                    // Block coordinates inside the section column, then
                    // voxel coordinates (2^level blocks per voxel).
                    let bx = (cx - fx * side) * 16 + i32::from(e.x);
                    let bz = (cz - fz * side) * 16 + i32::from(e.z);
                    let (vx, vz) = (bx >> level, bz >> level);
                    let sy = e.y >> (4 + level);
                    let vy = (e.y >> level) & 15;
                    let Ok(voxel) = u16::try_from((vy * 16 + vz) * 16 + vx) else {
                        continue;
                    };
                    let light = voxels.entry(sy).or_default().entry(voxel).or_insert(0);
                    *light = (*light).max(e.light);
                }
            }
        }
        voxels
            .into_iter()
            .map(|(sy, m)| {
                let list = m
                    .into_iter()
                    .map(|(voxel, light)| LodEmitter { voxel, light })
                    .collect();
                (sy, list)
            })
            .collect()
    }
}

/// The light-emitting blocks of a column (sections bottom first).
fn column_emitters(sections: &[Section], emission: &[u8]) -> Vec<Emitter> {
    let emits = |s: BlockStateId| emission.get(usize::from(s.0)).copied().unwrap_or(0) > 0;
    let mut out = Vec::new();
    for (sy, section) in sections.iter().enumerate() {
        if !section.may_contain(emits) {
            continue;
        }
        let base = i32::try_from(sy * 16).unwrap_or(i32::MAX);
        for i in 0..world::SECTION_VOLUME {
            let light = emission
                .get(usize::from(section.get(i).0))
                .copied()
                .unwrap_or(0);
            if light == 0 {
                continue;
            }
            // YZX order (y major); `i < 4096`, so the parts fit.
            let (x, z, y) = (i & 15, (i >> 4) & 15, i >> 8);
            out.push(Emitter {
                x: u8::try_from(x).unwrap_or(0),
                y: base + i32::try_from(y).unwrap_or(0),
                z: u8::try_from(z).unwrap_or(0),
                light: light.min(15),
            });
        }
    }
    out
}

fn run(
    rx: &Receiver<Feed>,
    shared: &Mutex<Shared>,
    mut dims: HashMap<u8, Dimension>,
    emission: &[u8],
) {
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
            let Some(dim) = dims.get_mut(&d) else {
                continue;
            };
            dim.pyramid
                .insert_columns(cols.iter().map(|(pos, s)| (*pos, s.as_slice())));
            let lit = dim.emitters.update(&cols, emission);
            publish(d, dim, lit, shared);
        }
        for tx in flushes {
            let _ = tx.send(());
        }
    }
}

/// Re-encodes the sections that changed (blocks or emitters) and those a
/// batch made complete.
fn publish(dimension: u8, dim: &mut Dimension, lit: Vec<(u8, SectionKey)>, shared: &Mutex<Shared>) {
    let p = &mut dim.pyramid;
    let mut keys = p.take_changed();
    // Sections that were built before their last column arrived become
    // complete without changing: publish those too.
    keys.extend(p.newly_complete());
    keys.extend(lit);
    let mut seen = HashSet::with_capacity(keys.len());
    // Level and position, and the new message (`None`: no longer served).
    let mut out: Vec<(LevelKey, Option<Arc<[u8]>>)> = Vec::with_capacity(keys.len());
    let mut buf = Vec::new();
    for (level, key) in keys {
        if !seen.insert((level, key)) || !p.complete(level, key) {
            continue;
        }
        let emitters = dim.emitters.of(level, key);
        let section = p.section(level, key);
        let bytes = if section.is_none() && emitters.is_empty() {
            None
        } else {
            buf.clear();
            match section {
                Some(s) => s.encode(&mut buf),
                None => Section::new().encode(&mut buf),
            }
            message(dimension, level, key, &buf, emitters)
        };
        out.push(((level, key), bytes));
    }
    if out.is_empty() {
        return;
    }
    let mut s = lock(shared);
    for (k, bytes) in out {
        let full = (dimension, k.0, k.1);
        // Announced when served now or before (a section that stays empty
        // is not news).
        let announce = match bytes {
            Some(b) => {
                s.encoded.insert(full, b);
                true
            }
            None => s.encoded.remove(&full).is_some(),
        };
        if announce {
            s.changed.entry(dimension).or_default().push(k);
        }
    }
}

/// The `ChunkStream::LodSection` message of one section.
fn message(
    dimension: u8,
    level: u8,
    (x, y, z): SectionKey,
    section: &[u8],
    emitters: &[LodEmitter],
) -> Option<Arc<[u8]>> {
    let key = LodSectionKey { level, x, y, z };
    let payload = LodSectionPayload::encode(dimension, key, section, emitters).ok()?;
    ChunkStream::LodSection(payload)
        .encode()
        .ok()
        .map(Arc::from)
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

    /// Decodes a served message: the section and its emitters.
    fn served(bytes: &[u8]) -> (Section, Vec<LodEmitter>) {
        let Ok(ChunkStream::LodSection(p)) = ChunkStream::decode(bytes) else {
            panic!("not a LodSection message");
        };
        let (raw, emitters) = p.decode().expect("payload");
        (Section::decode(&raw).expect("section").0, emitters)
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
        assert!(lod.take_changed(0).is_empty());
        lod.columns(0, vec![at(1, 1)]);
        lod.flush();
        let bytes = lod.section((0, 1, (0, 0, 0))).expect("complete level 1");
        let (s, emitters) = served(&bytes);
        assert!(!s.all_air());
        assert!(emitters.is_empty());
        assert_eq!(lod.section((0, 2, (0, 0, 0))), None, "level 2 needs 16");
        let changed = lod.take_changed(0);
        assert!(changed.contains(&(1, (0, 0, 0))), "{changed:?}");
        assert!(changed.contains(&(1, (0, 1, 0))), "{changed:?}");
        // An edit: column (1, 1) cleared.
        lod.columns(0, vec![(ColumnPos { x: 1, z: 1 }, vec![Section::new(); 4])]);
        lod.flush();
        assert!(lod.take_changed(0).contains(&(1, (0, 0, 0))));
        assert!(lod.section((0, 1, (0, 0, 0))).is_some(), "3 columns left");
        // An unknown dimension is ignored.
        lod.columns(7, vec![at(5, 5)]);
        lod.flush();
        assert!(lod.take_changed(7).is_empty());
        assert!(lod.take_changed(0).is_empty());
        let (n, bytes) = lod.stats();
        assert!(n >= 2 && bytes > 0);
    }

    #[test]
    fn emitters_keep_the_strongest_light_under_each_voxel() {
        let reg = registry();
        let mut lights: Vec<(BlockStateId, u8)> = (1..u16::try_from(reg.len()).unwrap_or(1))
            .map(BlockStateId)
            .map(|s| (s, reg.props(s).light_emission))
            .filter(|&(_, l)| l > 0)
            .collect();
        lights.sort_by_key(|&(_, l)| l);
        let (Some(&(weak, weak_l)), Some(&(strong, strong_l))) = (lights.first(), lights.last())
        else {
            panic!("the classic build has light emitters");
        };
        let lod = VoxelLodService::start(&reg, &[0, 1]);
        let air = || vec![Section::new(); 4];
        // Column (0, 0): two emitters in one level-1 voxel (blocks 0..2 of
        // x, y 32..34, z), and one emitter alone higher up.
        let mut s2 = Section::new();
        s2.set(0, weak); // (0, 32, 0)
        s2.set((16 + 1) * 16 + 1, strong); // (1, 33, 1)
        let mut s3 = Section::new();
        s3.set((5 * 16 + 4) * 16 + 6, weak); // (6, 53, 4)
        let mut c = air();
        c[2] = s2;
        c[3] = s3;
        let cols: Vec<(ColumnPos, Vec<Section>)> = (0..16)
            .flat_map(|x| (0..16).map(move |z| (x, z)))
            .map(|(x, z)| {
                let s = if (x, z) == (0, 0) { c.clone() } else { air() };
                (ColumnPos { x, z }, s)
            })
            .collect();
        lod.columns(0, cols);
        lod.flush();
        // Level 1: section y 1 (blocks 32..64): voxel (0, 0, 0) holds the
        // strongest of the two; voxel (3, 10, 2) the weak one.
        let (_, e1) = served(&lod.section((0, 1, (0, 1, 0))).expect("level 1"));
        assert_eq!(
            e1,
            vec![
                LodEmitter {
                    voxel: 0,
                    light: strong_l.max(weak_l),
                },
                LodEmitter {
                    voxel: (10 * 16 + 2) * 16 + 3,
                    light: weak_l,
                },
            ]
        );
        // Level 4: one section of 256 blocks, voxels of 16 blocks: both
        // emitters fall in voxel (0, 2, 0) and (0, 3, 0).
        let (_, e4) = served(&lod.section((0, 4, (0, 0, 0))).expect("level 4"));
        assert_eq!(
            e4.iter().map(|e| (e.voxel, e.light)).collect::<Vec<_>>(),
            vec![(2 * 256, strong_l.max(weak_l)), (3 * 256, weak_l)]
        );
        assert!(lod.take_changed(0).contains(&(4, (0, 0, 0))));
        // Removing the torches removes the emitters and the served section.
        lod.columns(0, vec![(ColumnPos { x: 0, z: 0 }, air())]);
        lod.flush();
        assert_eq!(lod.section((0, 1, (0, 1, 0))), None);
        assert_eq!(lod.section((0, 4, (0, 0, 0))), None);
        let changed = lod.take_changed(0);
        assert!(changed.contains(&(1, (0, 1, 0))), "{changed:?}");
        assert!(changed.contains(&(4, (0, 0, 0))), "{changed:?}");
        // Other dimensions see nothing.
        assert!(lod.take_changed(1).is_empty());
    }

    #[test]
    fn ahead_footprints_cover_the_radius_nearest_first_once() {
        for (center, radius) in [
            (ColumnPos { x: 0, z: 0 }, 0),
            (ColumnPos { x: 5, z: -3 }, 40),
            (ColumnPos { x: -17, z: 31 }, 192),
        ] {
            let fps = ahead_footprints(center, radius);
            let f = |v: i32| v.div_euclid(FOOTPRINT_COLUMNS);
            assert_eq!(fps.first(), Some(&(f(center.x), f(center.z))));
            // Reference: every column within the radius lies in exactly
            // one listed footprint, and nothing else is listed.
            let want: HashSet<(i32, i32)> = (center.x - radius..=center.x + radius)
                .flat_map(|x| (center.z - radius..=center.z + radius).map(move |z| (f(x), f(z))))
                .collect();
            let got: HashSet<(i32, i32)> = fps.iter().copied().collect();
            assert_eq!(got.len(), fps.len(), "no duplicates");
            assert_eq!(got, want);
            // Nearest first: rings never go back.
            let ring = |&(x, z): &(i32, i32)| (x - f(center.x)).abs().max((z - f(center.z)).abs());
            assert!(fps.windows(2).all(|w| ring(&w[0]) <= ring(&w[1])));
        }
    }

    #[test]
    fn footprint_columns_are_the_footprint_nearest_first() {
        let center = ColumnPos { x: 3, z: 40 };
        let cols = footprint_columns((0, 2), center);
        assert_eq!(cols.len(), 256);
        assert_eq!(cols[0], center);
        let set: HashSet<ColumnPos> = cols.iter().copied().collect();
        assert_eq!(set.len(), 256);
        assert!(
            cols.iter()
                .all(|c| (0..16).contains(&c.x) && (32..48).contains(&c.z))
        );
    }
}
