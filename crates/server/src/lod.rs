//! Far-LOD height tiles for clients (T1-28, `docs/architecture/lod.md`,
//! "Far LOD from height tiles"). The client asks for tiles; workers sample
//! each dimension's generator (`GenContext::top`: the surface height and top
//! block, no caves) with the trees' crowns drawn over it (T1-33: the real
//! trees up to level 3, an estimate from the biome's density beyond) and
//! encode a `ChunkStream::Lod` message, shared
//! between players through a bounded cache. The seed never leaves the
//! server (ADR-0011).
//!
//! Edits (T1-43, `lod.md`, "Edits in the far LOD"): the world thread hands
//! the surface of every edited column to [`LodService::column_edited`];
//! samples in edited columns come from that surface instead of the
//! generator, and the tiles over the column leave the cache.
//!
//! Not yet: requests are not checked against the player's position (a tile
//! only holds surface heights and top blocks).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crossbeam_channel::{Receiver, Sender};
use protocol::{ChunkStream, LodPayload, LodTileXz, Message};
use tokio::sync::oneshot;
use world::{BlockStateId, Column, ColumnPos, SECTION_SIZE};
use worldgen::GenContext;

/// Encoded tiles kept for other players at most.
const CACHE_TILES: usize = 4096;
/// The largest tile coordinate served (keeps `x · 2048` far inside `i32`).
const MAX_TILE_COORD: i32 = 1 << 18;
/// LOD streams (tiles and voxel sections) one connection may have in flight.
pub const MAX_IN_FLIGHT: usize = 64;
/// Slots of those that voxel sections (T1-59) never take, so the tiles
/// keep flowing behind a burst of section answers.
pub const TILES_RESERVED: usize = 16;
/// QUIC priority of LOD streams: after every column (columns use minus
/// their distance in columns).
pub const LOD_PRIORITY: i32 = -10_000;

type Key = (u8, LodTileXz);

/// The surface of a column as edits left it: per block column (`z * 16 +
/// x`) the y of the topmost non-air block and that block. An all-air block
/// column keeps the generator's sample (`None`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnSurface {
    tops: Box<[Option<(i16, u16)>; 256]>,
}

impl ColumnSurface {
    /// The surface of `column`'s current blocks; all-air sections are
    /// skipped.
    #[must_use]
    pub fn of(column: &Column) -> Self {
        let mut tops: Box<[Option<(i16, u16)>; 256]> = Box::new([None; 256]);
        let mut left = 256usize;
        let min_y = column.bounds().min_y();
        for (si, section) in column.sections().iter().enumerate().rev() {
            if left == 0 {
                break;
            }
            if section.all_air() {
                continue;
            }
            let base = min_y + si as i32 * SECTION_SIZE;
            for ly in (0..SECTION_SIZE as usize).rev() {
                for k in 0..256 {
                    if tops[k].is_some() {
                        continue;
                    }
                    let b = section.get(ly * 256 + k);
                    if b != BlockStateId::AIR {
                        tops[k] = Some((clamp_y(base + ly as i32), b.0));
                        left -= 1;
                    }
                }
            }
        }
        Self { tops }
    }

    /// The top at local `(x, z)` (`0..16`), if the block column has any
    /// block.
    #[must_use]
    pub fn top(&self, x: usize, z: usize) -> Option<(i16, u16)> {
        self.tops[(z & 15) * 16 + (x & 15)]
    }
}

/// The edited-surfaces file: magic, version, column count, then per
/// column x, z (`i32`) and 256 × (height `i16`, state `u16`), height
/// `i16::MIN` for an all-air block column; little endian.
const SURFACES_MAGIC: &[u8; 4] = b"VXLS";
const SURFACES_VERSION: u32 = 1;
const SURFACE_RECORD: usize = 8 + 256 * 4;

/// The tile cache and the edited surfaces, shared by the workers.
#[derive(Default)]
struct State {
    cache: HashMap<Key, Arc<[u8]>>,
    edits: HashMap<(u8, ColumnPos), Arc<ColumnSurface>>,
    /// Counts edits: a worker that started before an edit does not cache
    /// its (stale) bytes.
    epoch: u64,
}

impl State {
    /// The edited samples of a tile (`j * 32 + i`), `None` where the
    /// generator's sample stands; empty when the dimension has no edits.
    fn edited_samples(&self, dimension: u8, key: lod::TileKey) -> Vec<Option<(i16, u16)>> {
        if self.edits.is_empty() {
            return Vec::new();
        }
        let n = lod::TILE_SAMPLES;
        let mut out = vec![None; n * n];
        let mut any = false;
        for j in 0..n {
            for i in 0..n {
                let (x, z) = key.sample_pos(i, j);
                let c = ColumnPos {
                    x: x.div_euclid(16),
                    z: z.div_euclid(16),
                };
                if let Some(s) = self.edits.get(&(dimension, c)) {
                    out[j * n + i] = s.top(x.rem_euclid(16) as usize, z.rem_euclid(16) as usize);
                    any |= out[j * n + i].is_some();
                }
            }
        }
        if !any {
            out.clear();
        }
        out
    }
}

/// The tiles (one per level) whose square holds column `c`.
#[must_use]
pub fn tiles_over(c: ColumnPos) -> [LodTileXz; lod::MAX_LEVEL as usize] {
    std::array::from_fn(|i| {
        let level = i as u8 + 1;
        let side = lod::tile_blocks(level);
        LodTileXz {
            level,
            x: (c.x * 16).div_euclid(side),
            z: (c.z * 16).div_euclid(side),
        }
    })
}

/// LOD workers for a server with `threads` generation workers (T1-34): 2,
/// up to 4 on machines with many cores. They run at the lowest priority,
/// like the job pools, so they never preempt the game's main thread.
#[must_use]
pub fn worker_threads(threads: usize) -> usize {
    (threads / 2).clamp(2, 4)
}

struct Job {
    key: Key,
    reply: oneshot::Sender<Option<Arc<[u8]>>>,
}

/// Samples and serves far-LOD tiles of every dimension.
pub struct LodService {
    jobs: Sender<Job>,
    state: Arc<Mutex<State>>,
    dimensions: Vec<u8>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl LodService {
    /// Starts `threads` workers over the dimensions' generators
    /// (`(index, context)`).
    #[must_use]
    pub fn start(contexts: Vec<(u8, Arc<GenContext>)>, threads: usize) -> Arc<Self> {
        let (jobs, rx) = crossbeam_channel::unbounded::<Job>();
        let state: Arc<Mutex<State>> = Arc::default();
        let dimensions = contexts.iter().map(|(d, _)| *d).collect();
        let contexts: Arc<HashMap<u8, Arc<GenContext>>> = Arc::new(contexts.into_iter().collect());
        for i in 0..threads.max(1) {
            let (rx, state, contexts) = (rx.clone(), Arc::clone(&state), Arc::clone(&contexts));
            let _ = std::thread::Builder::new()
                .name(format!("lod-{i}"))
                .spawn(move || {
                    let _ = thread_priority::set_current_thread_priority(
                        thread_priority::ThreadPriority::Min,
                    );
                    work(&rx, &state, &contexts);
                });
        }
        Arc::new(Self {
            jobs,
            state,
            dimensions,
        })
    }

    /// Records the surface of an edited column of `dimension` and drops the
    /// cached tiles over it. Returns those tiles (one per level): clients
    /// holding them should ask again.
    pub fn column_edited(
        &self,
        dimension: u8,
        column: ColumnPos,
        surface: ColumnSurface,
    ) -> [LodTileXz; lod::MAX_LEVEL as usize] {
        let tiles = tiles_over(column);
        let mut s = lock(&self.state);
        s.edits.insert((dimension, column), Arc::new(surface));
        for t in tiles {
            s.cache.remove(&(dimension, t));
        }
        s.epoch += 1;
        tiles
    }

    /// Writes the edited surfaces of `dimension` to `path` (through a
    /// temporary file, so a crash never leaves half a file).
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save_edits(&self, dimension: u8, path: &std::path::Path) -> std::io::Result<()> {
        let edits: Vec<(ColumnPos, Arc<ColumnSurface>)> = lock(&self.state)
            .edits
            .iter()
            .filter(|((d, _), _)| *d == dimension)
            .map(|((_, c), s)| (*c, Arc::clone(s)))
            .collect();
        let mut out = Vec::with_capacity(12 + edits.len() * SURFACE_RECORD);
        out.extend_from_slice(SURFACES_MAGIC);
        out.extend_from_slice(&SURFACES_VERSION.to_le_bytes());
        out.extend_from_slice(&(edits.len() as u32).to_le_bytes());
        for (c, s) in &edits {
            out.extend_from_slice(&c.x.to_le_bytes());
            out.extend_from_slice(&c.z.to_le_bytes());
            for t in s.tops.iter() {
                let (h, b) = t.unwrap_or((i16::MIN, 0));
                out.extend_from_slice(&h.to_le_bytes());
                out.extend_from_slice(&b.to_le_bytes());
            }
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &out)?;
        std::fs::rename(&tmp, path)
    }

    /// Reads the edited surfaces of `dimension` saved by
    /// [`Self::save_edits`]; a missing file is no edits. Returns the
    /// number of columns read.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be read or is malformed.
    pub fn load_edits(&self, dimension: u8, path: &std::path::Path) -> std::io::Result<usize> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "LOD surfaces file");
        if bytes.len() < 12 || &bytes[..4] != SURFACES_MAGIC {
            return Err(bad());
        }
        let word =
            |at: usize| -> [u8; 4] { [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]] };
        if u32::from_le_bytes(word(4)) != SURFACES_VERSION {
            return Err(bad());
        }
        let count = u32::from_le_bytes(word(8)) as usize;
        if bytes.len() != 12 + count * SURFACE_RECORD {
            return Err(bad());
        }
        let mut s = lock(&self.state);
        for r in bytes[12..].chunks_exact(SURFACE_RECORD) {
            let c = ColumnPos {
                x: i32::from_le_bytes([r[0], r[1], r[2], r[3]]),
                z: i32::from_le_bytes([r[4], r[5], r[6], r[7]]),
            };
            let mut tops: Box<[Option<(i16, u16)>; 256]> = Box::new([None; 256]);
            for (k, t) in r[8..].chunks_exact(4).enumerate() {
                let h = i16::from_le_bytes([t[0], t[1]]);
                if h != i16::MIN {
                    tops[k] = Some((h, u16::from_le_bytes([t[2], t[3]])));
                }
            }
            s.edits
                .insert((dimension, c), Arc::new(ColumnSurface { tops }));
            for t in tiles_over(c) {
                s.cache.remove(&(dimension, t));
            }
        }
        s.epoch += 1;
        Ok(count)
    }

    /// The number of edited columns kept (all dimensions).
    #[must_use]
    pub fn edited_columns(&self) -> usize {
        lock(&self.state).edits.len()
    }

    /// Asks for a tile: the encoded `ChunkStream::Lod` message, or `None`
    /// for an unknown dimension or a tile out of range.
    pub fn request(&self, dimension: u8, tile: LodTileXz) -> oneshot::Receiver<Option<Arc<[u8]>>> {
        let (reply, rx) = oneshot::channel();
        let key = (dimension, tile);
        let valid = self.dimensions.contains(&dimension)
            && (1..=lod::MAX_LEVEL).contains(&tile.level)
            && tile.x.abs() <= MAX_TILE_COORD
            && tile.z.abs() <= MAX_TILE_COORD;
        if !valid {
            let _ = reply.send(None);
            return rx;
        }
        let cached = lock(&self.state).cache.get(&key).cloned();
        match cached {
            Some(bytes) => {
                let _ = reply.send(Some(bytes));
            }
            None => {
                let _ = self.jobs.send(Job { key, reply });
            }
        }
        rx
    }
}

/// The encoded message of a tile of `ctx`'s world as generated.
#[must_use]
pub fn encode_tile(ctx: &GenContext, dimension: u8, tile: LodTileXz) -> Option<Arc<[u8]>> {
    encode_edited_tile(ctx, dimension, tile, &[])
}

/// The encoded message of a tile with `edited` samples (`j * 32 + i`, empty
/// for none) standing for the generator's: their columns were edited.
#[must_use]
pub fn encode_edited_tile(
    ctx: &GenContext,
    dimension: u8,
    tile: LodTileXz,
    edited: &[Option<(i16, u16)>],
) -> Option<Arc<[u8]>> {
    let key = lod::TileKey {
        level: tile.level,
        x: tile.x,
        z: tile.z,
    };
    let exact = key.level <= EXACT_CANOPY_MAX_LEVEL;
    let mut t = lod::LodTile::sample(key, |x, z| {
        let s = ctx.surface(x, z);
        let (mut h, mut b) = ctx.top_of(s);
        if !exact && let Some((top, leaves)) = statistical_canopy(ctx, s, b) {
            (h, b) = (top, leaves);
        }
        (clamp_y(h), b.0)
    });
    if exact {
        overlay_canopy(ctx, key, &mut t.heights, &mut t.blocks);
    }
    // The real column already has its trees: an edited sample replaces the
    // canopy too.
    for (k, e) in edited.iter().enumerate() {
        if let Some((h, b)) = *e {
            t.heights[k] = h;
            t.blocks[k] = b;
        }
    }
    let payload = LodPayload::encode(dimension, tile, &t.heights, &t.blocks).ok()?;
    ChunkStream::Lod(payload).encode().ok().map(Arc::from)
}

/// The coarsest level whose canopy comes from the generator's real trees;
/// coarser tiles estimate it from the biome's tree density.
const EXACT_CANOPY_MAX_LEVEL: u8 = 3;

fn clamp_y(h: i32) -> i16 {
    h.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// The share of a cell crowns must cover to draw it as canopy: fine cells
/// need most of their area, coarse ones less, because seen from far away at
/// a low angle the crowns hide the ground between them.
fn canopy_threshold(level: u8) -> f32 {
    match level {
        1 => 0.5,
        2 => 0.35,
        _ => 0.2,
    }
}

/// Draws the crowns of the real trees (`worldgen::stages::trees_in_column`,
/// the same decisions the generator writes) over a tile's samples: every
/// cell whose area the crown squares cover enough takes the tallest crown's
/// top and leaves.
fn overlay_canopy(ctx: &GenContext, key: lod::TileKey, heights: &mut [i16], blocks: &mut [u16]) {
    use worldgen::stages::{CROWN_RADIUS, trees_in_column};
    const N: usize = lod::TILE_SAMPLES;
    let s = lod::spacing(key.level);
    let (ox, oz) = key.origin();
    let side = lod::tile_blocks(key.level);
    let mut cover = vec![0u32; N * N];
    let mut top = vec![(i32::MIN, 0u16); N * N];
    // Crowns reach CROWN_RADIUS (< 16) blocks past their column: one column
    // of margin finds every tree touching the tile.
    let (c0x, c0z) = (ox.div_euclid(16) - 1, oz.div_euclid(16) - 1);
    let (c1x, c1z) = ((ox + side).div_euclid(16), (oz + side).div_euclid(16));
    for cz in c0z..=c1z {
        for cx in c0x..=c1x {
            trees_in_column(ctx, cx, cz, |t| {
                let kind = &ctx.config.tree_kinds[t.kind];
                let crown = t.crown_top(kind.shape);
                // The crown's square, in blocks relative to the tile, half-open.
                let (x0, x1) = (t.x - CROWN_RADIUS - ox, t.x + CROWN_RADIUS + 1 - ox);
                let (z0, z1) = (t.z - CROWN_RADIUS - oz, t.z + CROWN_RADIUS + 1 - oz);
                if x1 <= 0 || z1 <= 0 || x0 >= side || z0 >= side {
                    return;
                }
                let (i0, i1) = (x0.max(0) / s, (x1.min(side) - 1) / s);
                let (j0, j1) = (z0.max(0) / s, (z1.min(side) - 1) / s);
                for j in j0..=j1 {
                    let dz = z1.min((j + 1) * s) - z0.max(j * s);
                    for i in i0..=i1 {
                        let dx = x1.min((i + 1) * s) - x0.max(i * s);
                        let k = j as usize * N + i as usize;
                        cover[k] += (dx * dz) as u32;
                        if crown > top[k].0 {
                            top[k] = (crown, kind.leaves.0);
                        }
                    }
                }
            });
        }
    }
    let need = canopy_threshold(key.level) * (s * s) as f32;
    for k in 0..N * N {
        let (crown, leaves) = top[k];
        if cover[k] as f32 >= need && crown > i32::from(heights[k]) {
            heights[k] = clamp_y(crown);
            blocks[k] = leaves;
        }
    }
}

/// The canopy of a coarse sample from its biome's tree density: the
/// expected share of ground under 5 × 5 crowns placed at random,
/// `1 - e^(-density · 25 / 256)`, against the coarse threshold; the leaves
/// of the biome's first tree kind at an average crown top.
fn statistical_canopy(
    ctx: &GenContext,
    s: worldgen::Surface,
    top: world::BlockStateId,
) -> Option<(i32, world::BlockStateId)> {
    let cfg = &ctx.config;
    let biome = &cfg.biomes[usize::from(s.biome)];
    // Trees grow on the biome's own top, not in water or on beaches.
    if top != biome.top || biome.trees_per_column <= 0.0 {
        return None;
    }
    let crown = f64::from((2 * worldgen::stages::CROWN_RADIUS + 1).pow(2));
    let covered = 1.0 - libm::exp(-biome.trees_per_column * crown / 256.0);
    if covered < f64::from(canopy_threshold(lod::MAX_LEVEL)) {
        return None;
    }
    let kind = &cfg.tree_kinds[biome.trees.first().map_or(0, |k| usize::from(*k))];
    let trunk = (kind.min_trunk + kind.max_trunk) / 2;
    let spot = worldgen::stages::TreeSpot {
        x: 0,
        z: 0,
        base: s.height + 1,
        trunk,
        kind: 0,
    };
    Some((spot.crown_top(kind.shape), kind.leaves))
}

fn work(rx: &Receiver<Job>, state: &Mutex<State>, contexts: &HashMap<u8, Arc<GenContext>>) {
    while let Ok(job) = rx.recv() {
        if job.reply.is_closed() {
            continue;
        }
        let (dimension, tile) = job.key;
        let key = lod::TileKey {
            level: tile.level,
            x: tile.x,
            z: tile.z,
        };
        let (hit, edited, epoch) = {
            let s = lock(state);
            match s.cache.get(&job.key) {
                Some(b) => (Some(Arc::clone(b)), Vec::new(), s.epoch),
                None => (None, s.edited_samples(dimension, key), s.epoch),
            }
        };
        let bytes = hit.or_else(|| {
            let bytes = encode_edited_tile(contexts.get(&dimension)?, dimension, tile, &edited)?;
            let mut s = lock(state);
            if s.epoch == epoch {
                if s.cache.len() >= CACHE_TILES {
                    s.cache.clear();
                }
                s.cache.insert(job.key, Arc::clone(&bytes));
            }
            Some(bytes)
        });
        let _ = job.reply.send(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_encode_and_the_service_answers_from_its_cache() {
        let mods = world::modset::source_build("classic_plus").expect("build");
        let reg = mods.registry_builder().expect("b").build().expect("r");
        let cfg = worldgen::WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("c"),
            &reg,
        )
        .expect("cfg");
        let ctx = Arc::new(GenContext::new(7, cfg, world::WorldBounds::default()));
        let tile = LodTileXz {
            level: 2,
            x: 1,
            z: -1,
        };
        let t = std::time::Instant::now();
        let bytes = encode_tile(&ctx, 0, tile).expect("encodes");
        let took = t.elapsed();
        let Ok(ChunkStream::Lod(p)) = ChunkStream::decode(&bytes) else {
            panic!("a LOD message");
        };
        let (heights, states) = p.decode().expect("decodes");
        let key = lod::TileKey {
            level: 2,
            x: 1,
            z: -1,
        };
        let (x, z) = key.sample_pos(5, 7);
        let (h, b) = ctx.top(x, z);
        let leaves: Vec<u16> = ctx.config.tree_kinds.iter().map(|k| k.leaves.0).collect();
        let k = 7 * 32 + 5;
        if leaves.contains(&states[k]) {
            assert!(heights[k] > h as i16, "a crown stands over the ground");
        } else {
            assert_eq!((heights[k], states[k]), (h as i16, b.0));
        }
        println!("level 2 tile: {} bytes, encoded in {took:?}", bytes.len());
        assert!(bytes.len() < 8 * 1024);
        // The service: a fresh request computes, a second comes from the cache,
        // an unknown dimension or an out-of-range tile gets nothing.
        let service = LodService::start(vec![(0, ctx)], 1);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("rt");
        rt.block_on(async {
            let a = service
                .request(0, tile)
                .await
                .expect("answer")
                .expect("tile");
            let b = service
                .request(0, tile)
                .await
                .expect("answer")
                .expect("cached");
            assert!(Arc::ptr_eq(&a, &b), "the second answer is the cached bytes");
            assert!(service.request(9, tile).await.expect("answer").is_none());
            let far = LodTileXz {
                level: 1,
                x: MAX_TILE_COORD + 1,
                z: 0,
            };
            assert!(service.request(0, far).await.expect("answer").is_none());
        });
    }

    #[test]
    fn lod_workers_grow_with_the_generation_workers() {
        assert_eq!(worker_threads(1), 2);
        assert_eq!(worker_threads(3), 2, "the 8-thread laptop");
        assert_eq!(worker_threads(7), 3);
        assert_eq!(worker_threads(14), 4);
    }

    #[test]
    fn forests_show_their_canopy_at_every_level() {
        let mods = world::modset::source_build("classic_plus").expect("build");
        let reg = mods.registry_builder().expect("b").build().expect("r");
        let cfg = worldgen::WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("c"),
            &reg,
        )
        .expect("cfg");
        let ctx = GenContext::new(7, cfg, world::WorldBounds::default());
        let leaves: Vec<u16> = ctx.config.tree_kinds.iter().map(|k| k.leaves.0).collect();
        for level in 1..=lod::MAX_LEVEL {
            // Tiles around the origin until one has canopy: a forest is
            // never far.
            let r = if level <= 2 { 4 } else { 1 };
            let t = std::time::Instant::now();
            let mut found = 0;
            let mut tiles = 0;
            'search: for z in -r..=r {
                for x in -r..=r {
                    let tile = LodTileXz { level, x, z };
                    let bytes = encode_tile(&ctx, 0, tile).expect("encodes");
                    tiles += 1;
                    let Ok(ChunkStream::Lod(p)) = ChunkStream::decode(&bytes) else {
                        panic!("a LOD message");
                    };
                    let (_, states) = p.decode().expect("decodes");
                    found += states.iter().filter(|b| leaves.contains(b)).count();
                    if found > 0 {
                        break 'search;
                    }
                }
            }
            println!(
                "level {level}: {found} canopy samples, {:?} per tile",
                t.elapsed() / tiles
            );
            assert!(found > 0, "level {level} draws no canopy");
        }
    }

    #[test]
    fn edited_columns_show_in_their_tiles() {
        let mods = world::modset::source_build("classic_plus").expect("build");
        let reg = mods.registry_builder().expect("b").build().expect("r");
        let cfg = worldgen::WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("c"),
            &reg,
        )
        .expect("cfg");
        let bounds = world::WorldBounds::default();
        let ctx = Arc::new(GenContext::new(7, cfg, bounds));
        let stone = reg
            .id_table()
            .names
            .iter()
            .position(|n| n.contains("stone"))
            .expect("stone");
        let stone = BlockStateId(u16::try_from(stone).expect("id"));
        // A tower at y 200 over the west half of column (1, 0); the east
        // half stays air, so the generator's samples stand there.
        let c = ColumnPos { x: 1, z: 0 };
        let mut column = Column::new(c, bounds);
        for z in 0..16 {
            for x in 0..8 {
                column.set(x, 200, z, stone, &reg).expect("in bounds");
                column.set(x, 150, z, stone, &reg).expect("in bounds");
            }
        }
        let surface = ColumnSurface::of(&column);
        assert_eq!(surface.top(3, 9), Some((200, stone.0)));
        assert_eq!(surface.top(12, 9), None);
        let tiles = tiles_over(c);
        assert_eq!(
            tiles[0],
            LodTileXz {
                level: 1,
                x: 0,
                z: 0
            }
        );
        assert_eq!(
            tiles[4],
            LodTileXz {
                level: 5,
                x: 0,
                z: 0
            }
        );
        assert_eq!(
            tiles_over(ColumnPos { x: -1, z: 8 })[0],
            LodTileXz {
                level: 1,
                x: -1,
                z: 1
            }
        );

        let service = LodService::start(vec![(0, Arc::clone(&ctx))], 1);
        let tile = tiles[0];
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("rt");
        let decode = |bytes: Arc<[u8]>| {
            let Ok(ChunkStream::Lod(p)) = ChunkStream::decode(&bytes) else {
                panic!("a LOD message");
            };
            p.decode().expect("decodes")
        };
        rt.block_on(async {
            let before = service
                .request(0, tile)
                .await
                .expect("answer")
                .expect("tile");
            let t = std::time::Instant::now();
            let dirty = service.column_edited(0, c, surface.clone());
            println!("column_edited: {:?}", t.elapsed());
            assert_eq!(dirty, tiles);
            assert_eq!(service.edited_columns(), 1);
            let after = service
                .request(0, tile)
                .await
                .expect("answer")
                .expect("tile");
            assert!(
                !Arc::ptr_eq(&before, &after),
                "the edit dropped the cached tile"
            );
            let (old, _) = decode(before);
            let (heights, states) = decode(after);
            let key = lod::TileKey {
                level: 1,
                x: 0,
                z: 0,
            };
            for j in 0..lod::TILE_SAMPLES {
                for i in 0..lod::TILE_SAMPLES {
                    let (x, z) = key.sample_pos(i, j);
                    let k = j * lod::TILE_SAMPLES + i;
                    if (16..24).contains(&x) && (0..16).contains(&z) {
                        assert_eq!((heights[k], states[k]), (200, stone.0), "edited at {x},{z}");
                    } else {
                        assert_eq!(heights[k], old[k], "unchanged at {x},{z}");
                    }
                }
            }
            // Other dimensions and the generator-only path are untouched.
            let plain = encode_tile(&ctx, 0, tile).expect("encodes");
            assert_eq!(decode(plain).0, old);
            // The surfaces survive a restart: saved, read by a new service.
            let dir = std::env::temp_dir().join(format!("lod-surfaces-{}", std::process::id()));
            let path = dir.join("overworld.surfaces");
            service.save_edits(0, &path).expect("saves");
            let restarted = LodService::start(vec![(0, Arc::clone(&ctx))], 1);
            assert_eq!(
                restarted.load_edits(0, &dir.join("none")).expect("missing"),
                0
            );
            assert_eq!(restarted.load_edits(0, &path).expect("loads"), 1);
            let again = restarted
                .request(0, tile)
                .await
                .expect("answer")
                .expect("tile");
            assert_eq!(decode(again), (heights, states));
            std::fs::write(&path, b"VXLS junk").expect("write");
            assert!(
                restarted.load_edits(0, &path).is_err(),
                "a malformed file is refused"
            );
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_column_surface_matches_a_scan_of_every_block() {
        let mods = world::modset::source_build("classic_plus").expect("build");
        let reg = mods.registry_builder().expect("b").build().expect("r");
        let cfg = worldgen::WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("c"),
            &reg,
        )
        .expect("cfg");
        let bounds = world::WorldBounds::default();
        let ctx = GenContext::new(3, cfg, bounds);
        let pipeline = worldgen::Pipeline::overworld();
        for (cx, cz) in [(0, 0), (5, -3), (-20, 11)] {
            let column = pipeline
                .generate(&ctx, ColumnPos { x: cx, z: cz })
                .into_column(&reg)
                .expect("column");
            let t = std::time::Instant::now();
            let surface = ColumnSurface::of(&column);
            println!("surface of ({cx}, {cz}): {:?}", t.elapsed());
            // Reference: every block from the top down.
            for z in 0..16 {
                for x in 0..16 {
                    let mut want = None;
                    for y in (bounds.min_y()..bounds.max_y()).rev() {
                        let b = column.get(x, y, z).expect("in bounds");
                        if b != BlockStateId::AIR {
                            want = Some((y as i16, b.0));
                            break;
                        }
                    }
                    assert_eq!(surface.top(x, z), want, "({cx}, {cz}) at {x},{z}");
                }
            }
        }
    }
}
