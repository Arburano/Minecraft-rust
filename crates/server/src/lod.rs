//! Far-LOD height tiles for clients (T1-28, `docs/architecture/lod.md`,
//! "Far LOD from height tiles"). The client asks for tiles; workers sample
//! each dimension's generator (`GenContext::top`: the surface height and top
//! block, no caves or trees) and encode a `ChunkStream::Lod` message, shared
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
                .spawn(move || work(&rx, &cache, &contexts));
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
    let t = lod::LodTile::sample(key, |x, z| {
        let (h, b) = ctx.top(x, z);
        (
            h.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            b.0,
        )
    });
    let payload = LodPayload::encode(dimension, tile, &t.heights, &t.blocks).ok()?;
    ChunkStream::Lod(payload).encode().ok().map(Arc::from)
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
        assert_eq!((heights[7 * 32 + 5], states[7 * 32 + 5]), (h as i16, b.0));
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
}
