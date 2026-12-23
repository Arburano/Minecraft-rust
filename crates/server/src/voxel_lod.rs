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
//! the same bytes. A complete all-air section is not kept (there are
//! many): it is answered as an empty section once every column of its
//! section column arrived ([`VoxelLodService::empty`]), so a client can
//! tell air from "not generated yet".
//!
//! Enclosed air, the air of a section column that is not reached from the
//! sky within that column, is filled before a section is encoded
//! ([`lod::enclosed`], ADR-0024): the walls of caves are 87–91 % of the
//! vertices of the far view, and nobody can see them from outside. The
//! pyramid keeps that air; only the sections served are filled.
//!
//! Served sections are kept in *groups*, one per level-4 section: the
//! level-4 section and the level 1–3 sections inside its volume. A group is
//! the unit of the disk (`lod_voxels/dim<N>/<x>.<y>.<z>.vox`, ADR-0023
//! decision 7) and of the memory limit: above it, the least recently
//! requested groups that are saved are dropped, and read back from disk
//! when a player asks for one of their sections (decision 6).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use lod::enclosed::EnclosedAir;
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

/// A group: dimension and level-4 section position.
type GroupKey = (u8, SectionKey);

/// A group's sections and their messages, sorted, as written to disk.
type GroupEntries = Vec<(LevelKey, Arc<[u8]>)>;

/// The group a section belongs to.
#[must_use]
fn group_of((dimension, level, (x, y, z)): VoxelKey) -> GroupKey {
    let s = u32::from(MAX_VOXEL_LEVEL.saturating_sub(level));
    (dimension, (x >> s, y >> s, z >> s))
}

/// The served sections of one level-4 section's volume.
#[derive(Default)]
struct Group {
    /// The `ChunkStream::LodSection` message of every complete section
    /// that holds a block or an emitter.
    sections: HashMap<LevelKey, Arc<[u8]>>,
    /// Message bytes of `sections`.
    bytes: usize,
    /// When a player last asked for one of its sections (`Shared::clock`).
    used: u64,
    /// Changed since it was last written to disk.
    dirty: bool,
}

#[derive(Default)]
struct Shared {
    /// The groups in memory.
    groups: HashMap<GroupKey, Group>,
    /// The groups saved on disk (in memory or not).
    on_disk: HashSet<GroupKey>,
    /// Message bytes of every group in memory.
    bytes: usize,
    /// Counts requests, for least recently requested.
    clock: u64,
    /// Complete sections whose contents changed, per dimension, for
    /// `LodSectionsChanged`.
    changed: HashMap<u8, Vec<(u8, SectionKey)>>,
    /// Section columns (level, x, z) per dimension whose columns all
    /// arrived: every section of them is known, also an all-air one, which
    /// is not kept as a message ([`VoxelLodService::empty`]).
    complete: HashMap<u8, HashSet<(u8, i32, i32)>>,
}

impl Shared {
    /// Puts a group read from disk in memory, unless one is there already
    /// or it was removed meanwhile.
    fn adopt(&mut self, key: GroupKey, mut group: Group) {
        if self.groups.contains_key(&key) || !self.on_disk.contains(&key) {
            return;
        }
        group.used = self.clock;
        self.bytes += group.bytes;
        self.groups.insert(key, group);
    }

    /// Drops the least recently requested saved groups until the messages
    /// fit in `limit` bytes. Changed groups stay until they are written.
    fn evict(&mut self, limit: usize) {
        if self.bytes <= limit {
            return;
        }
        let mut clean: Vec<(u64, GroupKey)> = self
            .groups
            .iter()
            .filter(|(k, g)| !g.dirty && self.on_disk.contains(k))
            .map(|(k, g)| (g.used, *k))
            .collect();
        clean.sort_unstable();
        for (_, k) in clean {
            if self.bytes <= limit {
                break;
            }
            if let Some(g) = self.groups.remove(&k) {
                self.bytes -= g.bytes;
            }
        }
    }
}

/// Where the groups are saved, and the registry they were encoded with.
#[derive(Clone)]
struct Store {
    dir: PathBuf,
    fingerprint: u64,
}

const MAGIC: &[u8; 4] = b"VLOD";
const VERSION: u8 = 1;
/// Sections in a group at most: 1 + 8 + 64 + 512.
const MAX_GROUP_SECTIONS: u32 = 585;
/// Bytes of one stored message at most (a section message is a few KiB).
const MAX_MESSAGE: u32 = 1 << 20;

impl Store {
    fn path(&self, (d, (x, y, z)): GroupKey) -> PathBuf {
        self.dir
            .join(format!("dim{d}"))
            .join(format!("{x}.{y}.{z}.vox"))
    }

    /// The groups saved for `dimensions`, from the file names.
    fn scan(&self, dimensions: &[u8]) -> HashSet<GroupKey> {
        let mut out = HashSet::new();
        for &d in dimensions {
            let Ok(entries) = std::fs::read_dir(self.dir.join(format!("dim{d}"))) else {
                continue;
            };
            for e in entries.flatten() {
                let name = e.file_name();
                let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".vox")) else {
                    continue;
                };
                let mut parts = stem.split('.').map(str::parse::<i32>);
                if let (Some(Ok(x)), Some(Ok(y)), Some(Ok(z)), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                {
                    out.insert((d, (x, y, z)));
                }
            }
        }
        out
    }

    /// Writes a group (to a temporary file first, then renamed).
    fn write(&self, key: GroupKey, sections: &[(LevelKey, Arc<[u8]>)]) -> std::io::Result<()> {
        let mut buf =
            Vec::with_capacity(17 + sections.iter().map(|(_, b)| 17 + b.len()).sum::<usize>());
        buf.extend_from_slice(MAGIC);
        buf.push(VERSION);
        buf.extend_from_slice(&self.fingerprint.to_le_bytes());
        let n = u32::try_from(sections.len()).map_err(std::io::Error::other)?;
        buf.extend_from_slice(&n.to_le_bytes());
        for ((level, (x, y, z)), bytes) in sections {
            buf.push(*level);
            for v in [x, y, z] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            let len = u32::try_from(bytes.len()).map_err(std::io::Error::other)?;
            buf.extend_from_slice(&len.to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        let path = self.path(key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &buf)?;
        std::fs::rename(&tmp, &path)
    }

    /// Reads a group; `None` when the file is missing, damaged, or was
    /// written with another block registry.
    fn read(&self, key: GroupKey) -> Option<Group> {
        let data = std::fs::read(self.path(key)).ok()?;
        parse_group(&data, self.fingerprint, key)
    }
}

/// Parses a group file, checking every bound and that every section lies
/// in the group.
fn parse_group(data: &[u8], fingerprint: u64, key: GroupKey) -> Option<Group> {
    let mut r = data;
    let mut take = |n: usize| -> Option<&[u8]> {
        let (a, b) = r.split_at_checked(n)?;
        r = b;
        Some(a)
    };
    if take(4)? != MAGIC || take(1)? != [VERSION] {
        return None;
    }
    if u64::from_le_bytes(take(8)?.try_into().ok()?) != fingerprint {
        return None;
    }
    let n = u32::from_le_bytes(take(4)?.try_into().ok()?);
    if n > MAX_GROUP_SECTIONS {
        return None;
    }
    let mut group = Group::default();
    for _ in 0..n {
        let level = *take(1)?.first()?;
        let mut v = [0i32; 3];
        for c in &mut v {
            *c = i32::from_le_bytes(take(4)?.try_into().ok()?);
        }
        let len = u32::from_le_bytes(take(4)?.try_into().ok()?);
        if !(1..=MAX_VOXEL_LEVEL).contains(&level) || len > MAX_MESSAGE {
            return None;
        }
        let k = (v[0], v[1], v[2]);
        if group_of((key.0, level, k)) != key {
            return None;
        }
        let bytes: Arc<[u8]> = Arc::from(take(usize::try_from(len).ok()?)?);
        group.bytes += bytes.len();
        group.sections.insert((level, k), bytes);
    }
    take(1).is_none().then_some(group)
}

/// Where and how much the service keeps.
#[derive(Clone, Debug)]
pub struct VoxelLodStorage {
    /// The `lod_voxels` folder of the world; `None` keeps nothing on disk
    /// (and then nothing is ever dropped from memory).
    pub dir: Option<PathBuf>,
    /// Message bytes kept in memory above which saved groups are dropped
    /// (ADR-0023 decision 6: 256 MiB by default).
    pub memory_limit: usize,
}

impl VoxelLodStorage {
    /// The default memory limit: 256 MiB.
    pub const DEFAULT_MEMORY_LIMIT: usize = 256 << 20;

    /// Memory only, no limit (tests).
    #[must_use]
    pub const fn memory() -> Self {
        Self {
            dir: None,
            memory_limit: usize::MAX,
        }
    }

    /// The world's `lod_voxels` folder with the default memory limit.
    #[must_use]
    pub fn in_world(world_dir: &Path) -> Self {
        Self {
            dir: Some(world_dir.join("lod_voxels")),
            memory_limit: Self::DEFAULT_MEMORY_LIMIT,
        }
    }
}

/// FNV-1a over the registry's state names in id order: changes whenever an
/// id would mean another state (stored sections hold state ids).
fn fingerprint(registry: &Registry) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for name in registry.id_table().names {
        for b in name.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Keeps the voxel LOD pyramids of every dimension.
pub struct VoxelLodService {
    feed: Sender<Feed>,
    shared: Arc<Mutex<Shared>>,
    store: Option<Store>,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl VoxelLodService {
    /// Starts the thread for `dimensions`, classing states with `registry`
    /// and keeping the served sections as `storage` says. Sections saved by
    /// an earlier run are served again (read when first asked for).
    #[must_use]
    pub fn start(registry: &Registry, dimensions: &[u8], storage: &VoxelLodStorage) -> Arc<Self> {
        let (feed, rx) = crossbeam_channel::unbounded();
        let store = storage.dir.clone().map(|dir| Store {
            dir,
            fingerprint: fingerprint(registry),
        });
        let shared: Arc<Mutex<Shared>> = Arc::new(Mutex::new(Shared {
            on_disk: store
                .as_ref()
                .map(|s| s.scan(dimensions))
                .unwrap_or_default(),
            ..Shared::default()
        }));
        let limit = if store.is_some() {
            storage.memory_limit
        } else {
            usize::MAX
        };
        let table = class_table(registry);
        let emission: Vec<u8> = (0..registry.len())
            .map(|i| u16::try_from(i).map_or(0, |i| registry.props(BlockStateId(i)).light_emission))
            .collect();
        let opaque: Vec<bool> = (0..registry.len())
            .map(|i| u16::try_from(i).is_ok_and(|i| registry.props(BlockStateId(i)).opaque))
            .collect();
        let pyramids: HashMap<u8, Dimension> = dimensions
            .iter()
            .map(|&d| {
                (
                    d,
                    Dimension {
                        pyramid: Pyramid::new(MipRule::PROPOSED, table.clone()),
                        emitters: Emitters::default(),
                        filler: EnclosedAir::new(),
                        filled: HashMap::new(),
                    },
                )
            })
            .collect();
        let s = Arc::clone(&shared);
        let thread_store = store.clone();
        let _ = std::thread::Builder::new()
            .name("voxel-lod".into())
            .spawn(move || {
                let _ = thread_priority::set_current_thread_priority(
                    thread_priority::ThreadPriority::Min,
                );
                let mut keeper = Keeper {
                    shared: &s,
                    store: thread_store,
                    limit,
                    written: Instant::now(),
                };
                run(&rx, &mut keeper, pyramids, &emission, &opaque);
            });
        Arc::new(Self {
            feed,
            shared,
            store,
        })
    }

    /// Columns of `dimension` that arrived (loaded or generated) or were
    /// edited, with their current sections.
    pub fn columns(&self, dimension: u8, columns: Vec<(ColumnPos, Vec<Section>)>) {
        if !columns.is_empty() {
            let _ = self.feed.send(Feed::Columns(dimension, columns));
        }
    }

    /// Waits until everything fed so far is in the pyramids and every
    /// changed group is on disk.
    pub fn flush(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        if self.feed.send(Feed::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// The encoded `ChunkStream::LodSection` message of a complete
    /// section, `None` while it is incomplete or holds neither a block nor
    /// an emitter. A group dropped from memory is read back from disk, so
    /// call this off the async workers (`spawn_blocking`).
    #[must_use]
    pub fn section(&self, key: VoxelKey) -> Option<Arc<[u8]>> {
        let g = group_of(key);
        let lk = (key.1, key.2);
        {
            let mut s = lock(&self.shared);
            s.clock += 1;
            let clock = s.clock;
            if let Some(group) = s.groups.get_mut(&g) {
                group.used = clock;
                return group.sections.get(&lk).cloned();
            }
            if !s.on_disk.contains(&g) {
                return None;
            }
        }
        // Read without the lock: the thread keeps feeding meanwhile.
        let group = self.store.as_ref()?.read(g)?;
        let mut s = lock(&self.shared);
        s.adopt(g, group);
        s.groups.get(&g)?.sections.get(&lk).cloned()
    }

    /// The `ChunkStream::LodSection` message of a section that is complete,
    /// all air and has no emitter: an empty section. `None` while a column
    /// under it has not arrived, so a client can tell air from "not
    /// generated yet" and hands a square over from tiles to sections only
    /// as a whole (ADR-0023 decision 6). [`Self::section`] answers
    /// everything else. Kept per section column, not per section, and not
    /// saved: after a restart a column is known complete again once its
    /// columns arrived again.
    #[must_use]
    pub fn empty(&self, key: VoxelKey) -> Option<Arc<[u8]>> {
        let (dimension, level, (x, _, z)) = key;
        let known = lock(&self.shared)
            .complete
            .get(&dimension)
            .is_some_and(|c| c.contains(&(level, x, z)));
        if !known {
            return None;
        }
        let mut buf = Vec::new();
        Section::new().encode(&mut buf);
        message(dimension, level, key.2, &buf, &[])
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

    /// Whether sections of the level-4 footprint `(fx, fz)` (16 × 16
    /// columns) of `dimension` are saved on disk. After a restart the
    /// pyramid is empty: an edit there reaches the voxel LOD only once
    /// every column under it has arrived again, so the world reloads them.
    #[must_use]
    pub fn saved(&self, dimension: u8, (fx, fz): (i32, i32)) -> bool {
        lock(&self.shared)
            .on_disk
            .iter()
            .any(|&(d, (x, _, z))| (d, x, z) == (dimension, fx, fz))
    }

    /// Served sections in memory and their message bytes.
    #[must_use]
    pub fn stats(&self) -> (usize, usize) {
        let s = lock(&self.shared);
        (s.groups.values().map(|g| g.sections.len()).sum(), s.bytes)
    }
}

/// Columns per side of a level-4 footprint (one level-4 section column:
/// 256 × 256 blocks).
pub const FOOTPRINT_COLUMNS: i32 = 1 << MAX_VOXEL_LEVEL;

/// The radius to generate ahead around a server whose view distance is
/// `view_distance` chunks (ADR-0023 decision 6): the voxel LOD rings reach
/// 16 times the full-data distance (a level-4 voxel is 16 blocks), and the
/// client's rings grow with that distance up to [`lod::MAX_RING_BASE`]
/// (12 chunks) only, so neither does this.
#[must_use]
pub fn ahead_radius(view_distance: i32) -> i32 {
    let base = (lod::MAX_RING_BASE / f64::from(world::SECTION_SIZE)) as i32;
    FOOTPRINT_COLUMNS * view_distance.clamp(0, base)
}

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
    /// Finds the air of a section column that nobody can see (ADR-0024).
    filler: EnclosedAir,
    /// Per section column (level, x, z): the sections served with their
    /// enclosed air filled, bit `y`. A section that was filled and is not
    /// any more is served again too.
    filled: HashMap<(u8, i32, i32), u64>,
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

/// The thread's side of the served sections: writing and the limit.
struct Keeper<'a> {
    shared: &'a Mutex<Shared>,
    store: Option<Store>,
    limit: usize,
    /// When changed groups were last written.
    written: Instant,
}

/// How often changed groups are written at most (a group changes many
/// times while the columns under it arrive).
const WRITE_EVERY: Duration = Duration::from_secs(1);

impl Keeper<'_> {
    /// Writes every changed group, then applies the memory limit.
    fn save(&mut self) {
        self.written = Instant::now();
        let Some(store) = &self.store else {
            return;
        };
        let dirty: Vec<(GroupKey, GroupEntries)> = {
            let mut s = lock(self.shared);
            s.groups
                .iter_mut()
                .filter(|(_, g)| g.dirty)
                .map(|(k, g)| {
                    g.dirty = false;
                    let mut v: Vec<_> = g
                        .sections
                        .iter()
                        .map(|(k, b)| (*k, Arc::clone(b)))
                        .collect();
                    v.sort_unstable_by_key(|(k, _)| *k);
                    (*k, v)
                })
                .collect()
        };
        let mut saved = Vec::with_capacity(dirty.len());
        for (k, sections) in dirty {
            match store.write(k, &sections) {
                Ok(()) => saved.push(k),
                Err(e) => {
                    eprintln!("server: saving voxel LOD {k:?}: {e}");
                    if let Some(g) = lock(self.shared).groups.get_mut(&k) {
                        g.dirty = true;
                    }
                }
            }
        }
        let mut s = lock(self.shared);
        s.on_disk.extend(saved);
        s.evict(self.limit);
    }

    /// Reads the saved groups among `keys` that are not in memory, so a
    /// change applies to the whole group.
    fn load(&self, keys: &[(LevelKey, Option<Arc<[u8]>>)], dimension: u8) {
        let Some(store) = &self.store else {
            return;
        };
        let missing: HashSet<GroupKey> = {
            let s = lock(self.shared);
            keys.iter()
                .map(|((l, k), _)| group_of((dimension, *l, *k)))
                .filter(|g| !s.groups.contains_key(g) && s.on_disk.contains(g))
                .collect()
        };
        for g in missing {
            match store.read(g) {
                Some(group) => lock(self.shared).adopt(g, group),
                None => {
                    // Damaged or from another registry: rebuilt from here.
                    lock(self.shared).on_disk.remove(&g);
                    let _ = std::fs::remove_file(store.path(g));
                }
            }
        }
    }
}

fn run(
    rx: &Receiver<Feed>,
    keeper: &mut Keeper<'_>,
    mut dims: HashMap<u8, Dimension>,
    emission: &[u8],
    opaque: &[bool],
) {
    loop {
        let first = match rx.recv_timeout(WRITE_EVERY) {
            Ok(f) => f,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                keeper.save();
                continue;
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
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
            publish(d, dim, lit, keeper, opaque);
        }
        if !flushes.is_empty() || keeper.written.elapsed() >= WRITE_EVERY {
            keeper.save();
        }
        for tx in flushes {
            let _ = tx.send(());
        }
    }
    keeper.save();
}

/// Re-encodes the sections that changed (blocks or emitters) and those a
/// batch made complete, with their enclosed air filled (ADR-0024). The
/// fill is that of a whole section column, so a changed section brings
/// every section of its column whose fill changed along; the pyramid
/// itself keeps the air.
fn publish(
    dimension: u8,
    dim: &mut Dimension,
    lit: Vec<(u8, SectionKey)>,
    keeper: &Keeper<'_>,
    opaque: &[bool],
) {
    let Dimension {
        pyramid: p,
        emitters,
        filler,
        filled,
    } = dim;
    let mut keys = p.take_changed();
    // Sections that were built before their last column arrived become
    // complete without changing: publish those too.
    let fresh = p.newly_complete();
    keys.extend(fresh.iter().copied());
    keys.extend(lit);
    let mut seen = HashSet::with_capacity(keys.len());
    // Section columns with something to encode: (level, x, z) → the y's.
    let mut columns: HashMap<(u8, i32, i32), u64> = HashMap::new();
    for (level, key) in keys {
        if !seen.insert((level, key)) || !p.complete(level, key) {
            continue;
        }
        *columns.entry((level, key.0, key.2)).or_default() |= 1 << key.1;
    }
    if columns.is_empty() {
        return;
    }
    let top = p.height_sections();
    // Level and position, and the new message (`None`: no longer served).
    let mut out: Vec<(LevelKey, Option<Arc<[u8]>>)> = Vec::new();
    let (mut buf, mut column) = (Vec::new(), Vec::<Option<&Section>>::new());
    for (&(level, x, z), changed) in columns.iter_mut() {
        // As the pyramid's: y up to the top world section, in this level's
        // sections.
        let n = ((top - 1) >> level) + 1;
        column.clear();
        for y in 0..n {
            column.push(p.section(level, (x, y, z)));
        }
        let now = filler.scan(&column);
        let was = if now == 0 {
            filled.remove(&(level, x, z)).unwrap_or(0)
        } else {
            filled.insert((level, x, z), now).unwrap_or(0)
        };
        let ys = *changed | was | now;
        let state = (now != 0)
            .then(|| fill_state(p, level, (x, z), n, opaque))
            .flatten();
        for y in 0..n {
            if ys >> y & 1 == 0 {
                continue;
            }
            let key = (x, y, z);
            let (held, lights) = (p.section(level, key).cloned(), emitters.of(level, key));
            let state = state.filter(|_| now >> y & 1 == 1);
            let mut section = held.clone().unwrap_or_else(Section::new);
            if held.is_none() && lights.is_empty() && state.is_none() {
                out.push(((level, key), None));
                continue;
            }
            if let Some(state) = state {
                filler.fill(y as usize, &mut section, state);
            }
            buf.clear();
            section.encode(&mut buf);
            out.push(((level, key), message(dimension, level, key, &buf, lights)));
        }
    }
    keeper.load(&out, dimension);
    let mut emptied = Vec::new();
    let mut guard = lock(keeper.shared);
    let s = &mut *guard;
    if !fresh.is_empty() {
        // One entry per section column (`fresh` lists each of its y).
        s.complete
            .entry(dimension)
            .or_default()
            .extend(fresh.iter().map(|&(l, (x, _, z))| (l, x, z)));
    }
    for (k, bytes) in out {
        let g = group_of((dimension, k.0, k.1));
        let group = s.groups.entry(g).or_default();
        let old = group.bytes;
        // Announced when served now or before (a section that stays empty
        // is not news).
        let announce = match bytes {
            Some(b) => {
                group.bytes += b.len();
                match group.sections.insert(k, b) {
                    Some(prev) => {
                        group.bytes -= prev.len();
                        // Same bytes (a restarted server rebuilding what
                        // it saved) are not news.
                        group.sections.get(&k).is_none_or(|b| *b != prev)
                    }
                    None => true,
                }
            }
            None => match group.sections.remove(&k) {
                Some(prev) => {
                    group.bytes -= prev.len();
                    true
                }
                None => false,
            },
        };
        if announce {
            group.dirty = true;
            s.changed.entry(dimension).or_default().push(k);
        }
        let new = group.bytes;
        if group.sections.is_empty() {
            s.groups.remove(&g);
            if s.on_disk.remove(&g) {
                emptied.push(g);
            }
        }
        s.bytes = s.bytes + new - old;
    }
    // A section of a column that has just completed and holds nothing is
    // not served, so nothing above names it: announce it too, or a client
    // that asked before the column was complete waits for its next retry.
    for &(l, key) in &fresh {
        let served = s
            .groups
            .get(&group_of((dimension, l, key)))
            .is_some_and(|g| g.sections.contains_key(&(l, key)));
        if !served {
            s.changed.entry(dimension).or_default().push((l, key));
        }
    }
    drop(guard);
    if let Some(store) = &keeper.store {
        for g in emptied {
            let _ = std::fs::remove_file(store.path(g));
        }
    }
}

/// What enclosed air is filled with (ADR-0024): the opaque state of the
/// column's lowest section that holds one, so caves close in rock; `None`
/// when the column has no opaque block, and then the air stays.
fn fill_state(
    p: &Pyramid,
    level: u8,
    (x, z): (i32, i32),
    sections: i32,
    opaque: &[bool],
) -> Option<BlockStateId> {
    let is_opaque = |b: BlockStateId| opaque.get(usize::from(b.0)).copied().unwrap_or(false);
    for y in 0..sections {
        if let Some(s) = p.section(level, (x, y, z))
            && s.may_contain(is_opaque)
        {
            return (0..world::SECTION_VOLUME)
                .map(|i| s.get(i))
                .find(|b| is_opaque(*b));
        }
    }
    None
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

    /// The first opaque state of the registry (the tests' "stone").
    fn stone(registry: &Registry) -> BlockStateId {
        (1..u16::try_from(registry.len()).unwrap_or(1))
            .map(BlockStateId)
            .find(|&s| registry.props(s).opaque)
            .expect("an opaque block")
    }

    /// A flat column: stone below y 40 (sections counted from the bottom).
    fn column(registry: &Registry) -> Vec<Section> {
        let stone = stone(registry);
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

    /// A column with a layer of air closed on every side inside the column
    /// (blocks y 8..24), stone below and a roof above it up to y 32;
    /// `shaft` cuts a way up through the roof (x and z 4..6).
    fn cavity(registry: &Registry, shaft: bool) -> Vec<Section> {
        let stone = stone(registry);
        let mut blocks = Box::new([BlockStateId::AIR; 2 * SECTION_VOLUME]);
        blocks.fill(stone);
        for y in 8..24 {
            blocks[y * 256..][..256].fill(BlockStateId::AIR);
        }
        if shaft {
            for y in 24..32 {
                for z in 4..6 {
                    blocks[(y * 16 + z) * 16 + 4..][..2].fill(BlockStateId::AIR);
                }
            }
        }
        let (lower, upper) = (
            blocks[..SECTION_VOLUME].try_into().expect("16³"),
            blocks[SECTION_VOLUME..].try_into().expect("16³"),
        );
        vec![
            Section::from_blocks(lower),
            Section::from_blocks(upper),
            Section::new(),
            Section::new(),
        ]
    }

    #[test]
    fn enclosed_air_is_served_filled_and_follows_edits() {
        let reg = registry();
        let lod = VoxelLodService::start(&reg, &[0], &VoxelLodStorage::memory());
        let closed = cavity(&reg, false);
        let at = |cols: &[Section]| -> Vec<(ColumnPos, Vec<Section>)> {
            (0..2)
                .flat_map(|x| (0..2).map(move |z| (ColumnPos { x, z }, cols.to_vec())))
                .collect()
        };
        lod.columns(0, at(&closed));
        lod.flush();
        // Level 1, section y 0 (blocks 0..32): the air's middle voxel
        // (blocks y 10..12).
        let key = (0, 1, (0, 0, 0));
        let middle = (5 * 16 + 3) * 16 + 3;
        let stone = stone(&reg);
        assert_eq!(
            served(&lod.section(key).expect("served")).0.get(middle),
            stone,
            "the enclosed air is served filled"
        );
        // The pyramid keeps the air: the same columns, built the same way.
        let mut p = Pyramid::new(MipRule::PROPOSED, class_table(&reg));
        p.insert_columns(at(&closed).iter().map(|(pos, s)| (*pos, s.as_slice())));
        assert_eq!(
            p.section(1, (0, 0, 0)).expect("built").get(middle),
            BlockStateId::AIR
        );
        assert!(
            served(&lod.empty((0, 1, (0, 1, 0))).expect("complete"))
                .0
                .all_air(),
            "the sky over the roof"
        );
        // A way up through the roof, in one of the four columns: the air
        // of the whole section column is open now, and served as air.
        let mut opened = at(&closed);
        opened[3].1 = cavity(&reg, true);
        lod.columns(0, opened);
        lod.flush();
        assert_eq!(
            served(&lod.section(key).expect("served")).0.get(middle),
            BlockStateId::AIR,
            "open air is served as air"
        );
        assert!(lod.take_changed(0).contains(&(1, (0, 0, 0))));
        // Closed again: filled again.
        lod.columns(0, at(&closed));
        lod.flush();
        assert_eq!(
            served(&lod.section(key).expect("served")).0.get(middle),
            stone,
            "filled again"
        );
    }

    #[test]
    fn sections_are_served_once_complete_and_edits_are_reported() {
        let reg = registry();
        let lod = VoxelLodService::start(&reg, &[0], &VoxelLodStorage::memory());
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
    fn a_complete_section_column_answers_its_empty_sections() {
        let reg = registry();
        let lod = VoxelLodService::start(&reg, &[0, 1], &VoxelLodStorage::memory());
        let mut s = Section::new();
        // Two blocks of one level-1 voxel (one block alone goes: the mip
        // rule needs two of eight).
        s.set(0, stone(&reg));
        s.set(1, stone(&reg));
        let rocky = vec![s, Section::new(), Section::new(), Section::new()];
        let air = || vec![Section::new(); 4];
        // Level 1: y 0 holds blocks 0..32 (the stone), y 1 blocks 32..64.
        let (bottom, top) = ((0, 1, (0, 0, 0)), (0, 1, (0, 1, 0)));
        lod.columns(
            0,
            vec![
                (ColumnPos { x: 0, z: 0 }, rocky),
                (ColumnPos { x: 1, z: 0 }, air()),
                (ColumnPos { x: 0, z: 1 }, air()),
            ],
        );
        lod.flush();
        assert_eq!(lod.empty(bottom), None, "3 of 4 columns");
        assert_eq!(lod.empty(top), None, "3 of 4 columns");
        lod.columns(0, vec![(ColumnPos { x: 1, z: 1 }, air())]);
        lod.flush();
        // The completed column names its served and its empty sections.
        let changed = lod.take_changed(0);
        assert!(changed.contains(&(1, (0, 0, 0))), "{changed:?}");
        assert!(changed.contains(&(1, (0, 1, 0))), "{changed:?}");
        assert!(!served(&lod.section(bottom).expect("a block")).0.all_air());
        assert_eq!(lod.section(top), None, "air is not kept as a message");
        let bytes = lod.empty(top).expect("complete and empty");
        let Ok(ChunkStream::LodSection(p)) = ChunkStream::decode(&bytes) else {
            panic!("not a LodSection message");
        };
        assert_eq!(p.dimension, 0);
        assert_eq!(
            (p.key.level, p.key.x, p.key.y, p.key.z),
            (1, 0, 1, 0),
            "the section asked for"
        );
        let (s, emitters) = served(&bytes);
        assert!(s.all_air());
        assert!(emitters.is_empty());
        // Not complete: another column, another level, another dimension.
        for key in [(0, 1, (1, 1, 0)), (0, 2, (0, 0, 0)), (1, 1, (0, 1, 0))] {
            assert_eq!(lod.empty(key), None, "{key:?}");
        }
        // The stone dug away: its section is answered empty too.
        lod.columns(0, vec![(ColumnPos { x: 0, z: 0 }, air())]);
        lod.flush();
        assert_eq!(lod.section(bottom), None);
        assert!(
            served(&lod.empty(bottom).expect("still complete"))
                .0
                .all_air()
        );
        assert!(lod.take_changed(0).contains(&(1, (0, 0, 0))));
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
        let lod = VoxelLodService::start(&reg, &[0, 1], &VoxelLodStorage::memory());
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

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("voxel-lod-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The 16 × 16 columns of level-4 footprint `(fx, fz)`, all `cols`.
    fn footprint(fx: i32, fz: i32, cols: &[Section]) -> Vec<(ColumnPos, Vec<Section>)> {
        footprint_columns((fx, fz), ColumnPos { x: 0, z: 0 })
            .into_iter()
            .map(|c| (c, cols.to_vec()))
            .collect()
    }

    #[test]
    fn served_sections_survive_a_restart_and_removals_reach_the_disk() {
        let reg = registry();
        let dir = scratch("restart");
        let storage = VoxelLodStorage::in_world(&dir);
        let cols = column(&reg);
        let lod = VoxelLodService::start(&reg, &[0], &storage);
        lod.columns(0, footprint(0, 0, &cols));
        lod.columns(0, footprint(1, 0, &cols));
        lod.flush();
        let keys = [(0, 4, (0, 0, 0)), (0, 1, (3, 1, 5)), (0, 3, (3, 0, 1))];
        let want: Vec<_> = keys
            .iter()
            .map(|&k| lod.section(k).expect("served"))
            .collect();
        let files = std::fs::read_dir(dir.join("lod_voxels").join("dim0"))
            .expect("dim0")
            .count();
        assert_eq!(files, 2, "one file per level-4 section");
        drop(lod);
        // A new run serves the same bytes before any column arrives.
        let again = VoxelLodService::start(&reg, &[0], &storage);
        assert_eq!(again.stats(), (0, 0), "nothing read until asked");
        for (k, w) in keys.iter().zip(&want) {
            assert_eq!(again.section(*k).as_deref(), Some(&w[..]), "{k:?}");
        }
        assert_eq!(again.section((0, 4, (5, 0, 5))), None);
        // Emptiness is not saved: after a restart a section column is known
        // complete again once its columns arrived.
        let sky = (0, 2, (4, 1, 0));
        assert_eq!(again.empty(sky), None, "no column arrived yet");
        // A footprint cleared by edits loses its file.
        again.columns(0, footprint(1, 0, &cols));
        again.columns(0, footprint(1, 0, &vec![Section::new(); 4]));
        again.flush();
        assert!(again.empty(sky).is_some(), "complete again");
        assert_eq!(again.section((0, 4, (1, 0, 0))), None);
        assert!(again.take_changed(0).contains(&(4, (1, 0, 0))));
        assert!(!dir.join("lod_voxels/dim0/1.0.0.vox").exists());
        assert!(again.saved(0, (0, 0)));
        assert!(!again.saved(0, (1, 0)), "its only group was removed");
        assert!(!again.saved(1, (0, 0)), "another dimension");
        assert!(dir.join("lod_voxels/dim0/0.0.0.vox").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_memory_limit_drops_saved_groups_and_reads_them_back() {
        let reg = registry();
        let dir = scratch("limit");
        let cols = column(&reg);
        let unlimited = VoxelLodService::start(&reg, &[0], &VoxelLodStorage::memory());
        let lod = VoxelLodService::start(
            &reg,
            &[0],
            &VoxelLodStorage {
                memory_limit: 1,
                ..VoxelLodStorage::in_world(&dir)
            },
        );
        for fp in [(0, 0), (1, 0), (0, 1)] {
            unlimited.columns(0, footprint(fp.0, fp.1, &cols));
            lod.columns(0, footprint(fp.0, fp.1, &cols));
        }
        unlimited.flush();
        lod.flush();
        let (n, bytes) = unlimited.stats();
        assert!(n > 3 && bytes > 1);
        // Saved and over the limit: nothing stays in memory.
        assert_eq!(lod.stats(), (0, 0));
        for k in [(0, 4, (0, 0, 0)), (0, 2, (5, 0, 1)), (0, 1, (1, 1, 12))] {
            assert_eq!(lod.section(k), unlimited.section(k), "{k:?}");
            assert!(lod.section(k).is_some(), "{k:?}");
        }
        // Read back on request, dropped again on the next save.
        assert!(lod.stats().1 > 0);
        lod.flush();
        assert_eq!(lod.stats(), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_or_foreign_group_files_are_refused() {
        let store = Store {
            dir: PathBuf::new(),
            fingerprint: 7,
        };
        let dir = scratch("parse");
        let store = Store { dir, ..store };
        let key = (0, (1, 0, -1));
        let msg: Arc<[u8]> = Arc::from(&b"message"[..]);
        let sections = vec![((4, (1, 0, -1)), Arc::clone(&msg)), ((1, (8, 7, -1)), msg)];
        store.write(key, &sections).expect("writes");
        let data = std::fs::read(store.path(key)).expect("file");
        let g = parse_group(&data, 7, key).expect("parses");
        assert_eq!(g.sections.len(), 2);
        assert_eq!(g.bytes, 14);
        assert_eq!(store.scan(&[0, 1]), HashSet::from([key]));
        assert!(parse_group(&data, 8, key).is_none(), "another registry");
        assert!(
            parse_group(&data, 7, (0, (1, 0, 0))).is_none(),
            "another group"
        );
        for cut in [0, 5, 16, data.len() - 1] {
            assert!(parse_group(&data[..cut], 7, key).is_none(), "cut at {cut}");
        }
        let mut long = data.clone();
        long.push(0);
        assert!(parse_group(&long, 7, key).is_none(), "trailing bytes");
        let mut huge = data;
        huge[13..17].copy_from_slice(&10_000u32.to_le_bytes());
        assert!(parse_group(&huge, 7, key).is_none(), "too many sections");
        let _ = std::fs::remove_dir_all(&store.dir);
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
    fn the_rings_are_generated_as_far_as_the_client_reaches() {
        // 16 columns per chunk of view distance, up to 12 chunks of it.
        for (view, radius) in [
            (0, 0),
            (-3, 0),
            (1, 16),
            (2, 32),
            (8, 128),
            (12, 192),
            (14, 192),
            (32, 192),
        ] {
            assert_eq!(ahead_radius(view), radius, "view {view}");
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
