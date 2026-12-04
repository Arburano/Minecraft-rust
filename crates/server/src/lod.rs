//! Far-LOD height tiles for clients (T1-28, `docs/architecture/lod.md`,
//! "Far LOD from height tiles"). The client asks for tiles; workers sample
//! each dimension's generator (`GenContext::top`: the surface height and top
//! block, no caves) with the trees' crowns drawn over it (T1-33: the real
//! trees up to level 3, an estimate from the biome's density beyond) and
//! encode a `ChunkStream::Lod` message, shared
//! between players through a bounded cache. The seed never leaves the
//! server (ADR-0011).
//!
//! Not yet: edits to generated terrain are not reflected (tiles come from
//! the generator), and requests are not checked against the player's
//! position (a tile only holds surface heights and top blocks).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crossbeam_channel::{Receiver, Sender};
use protocol::{ChunkStream, LodPayload, LodTileXz, Message};
use tokio::sync::oneshot;
use worldgen::GenContext;

/// Encoded tiles kept for other players at most.
const CACHE_TILES: usize = 4096;
/// The largest tile coordinate served (keeps `x · 2048` far inside `i32`).
const MAX_TILE_COORD: i32 = 1 << 18;
/// Tiles one connection may have in flight.
pub const MAX_IN_FLIGHT: usize = 64;
/// QUIC priority of LOD streams: after every column (columns use minus
/// their distance in columns).
pub const LOD_PRIORITY: i32 = -10_000;

type Key = (u8, LodTileXz);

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
    cache: Arc<Mutex<HashMap<Key, Arc<[u8]>>>>,
    dimensions: Vec<u8>,
}

impl LodService {
    /// Starts `threads` workers over the dimensions' generators
    /// (`(index, context)`).
    #[must_use]
    pub fn start(contexts: Vec<(u8, Arc<GenContext>)>, threads: usize) -> Arc<Self> {
        let (jobs, rx) = crossbeam_channel::unbounded::<Job>();
        let cache: Arc<Mutex<HashMap<Key, Arc<[u8]>>>> = Arc::default();
        let dimensions = contexts.iter().map(|(d, _)| *d).collect();
        let contexts: Arc<HashMap<u8, Arc<GenContext>>> = Arc::new(contexts.into_iter().collect());
        for i in 0..threads.max(1) {
            let (rx, cache, contexts) = (rx.clone(), Arc::clone(&cache), Arc::clone(&contexts));
            let _ = std::thread::Builder::new()
                .name(format!("lod-{i}"))
                .spawn(move || {
                    let _ = thread_priority::set_current_thread_priority(
                        thread_priority::ThreadPriority::Min,
                    );
                    work(&rx, &cache, &contexts);
                });
        }
        Arc::new(Self {
            jobs,
            cache,
            dimensions,
        })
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
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned();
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

/// The encoded message of a tile of `ctx`'s world.
#[must_use]
pub fn encode_tile(ctx: &GenContext, dimension: u8, tile: LodTileXz) -> Option<Arc<[u8]>> {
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
    let covered = 1.0 - (-biome.trees_per_column * crown / 256.0).exp();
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

fn work(
    rx: &Receiver<Job>,
    cache: &Mutex<HashMap<Key, Arc<[u8]>>>,
    contexts: &HashMap<u8, Arc<GenContext>>,
) {
    while let Ok(job) = rx.recv() {
        if job.reply.is_closed() {
            continue;
        }
        let (dimension, tile) = job.key;
        let hit = cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&job.key)
            .cloned();
        let bytes = hit.or_else(|| {
            let bytes = encode_tile(contexts.get(&dimension)?, dimension, tile)?;
            let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
            if c.len() >= CACHE_TILES {
                c.clear();
            }
            c.insert(job.key, Arc::clone(&bytes));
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
}
