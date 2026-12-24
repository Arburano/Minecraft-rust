//! Far LOD on the client (T1-28, `docs/architecture/lod.md`, "Far LOD from
//! height tiles"): which height tiles the rings around the player need,
//! asking the server for them, meshing what arrives within a time budget,
//! and handing meshes and removals to the renderer. The client never
//! generates terrain (ADR-0011).
//!
//! Meshing runs on the job pool's background workers when the session has
//! one (T1-60): the main thread only hands tiles over and collects meshes.
//! Without a pool (headless sessions, tests) tiles are meshed inline within
//! a time budget.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use engine_core::jobs::{CancelToken, JobPool, Priority};

use lod::traversal::{self, Bounds, Detail, Selection};
use lod::{FarKey, LodTile, LodVertex, TileKey, ViewCone, mesh_tile, refine_in_view, ring_tiles};

/// Tiles asked for and not yet received, at most.
const MAX_PENDING: usize = 48;
/// A request not answered this long is asked again.
const RETRY: Duration = Duration::from_secs(10);
/// Main-thread time per frame for meshing received tiles (no job pool).
const MESH_BUDGET: Duration = Duration::from_micros(1500);
/// Tiles being meshed on workers at once, at most: enough to keep the
/// workers busy, few enough that a ring change does not queue stale work.
const MAX_MESHING: usize = 16;
/// A tile no longer needed is drawn at most this long while the tiles
/// replacing it arrive.
const RETIRE_MAX: Duration = Duration::from_secs(3);

/// What the renderer must do with a far-LOD mesh.
pub enum LodChange<'a> {
    /// Upload (or replace) the mesh.
    Mesh(FarKey, &'a [LodVertex]),
    /// Drop the mesh.
    Remove(FarKey),
}

/// The least and the greatest height of a mesh.
type Heights = (f32, f32);

/// Selection by screen-space error instead of rings (T1-61).
struct Selecting {
    detail: Detail,
    result: Selection,
    /// The resident tiles changed: the walk must run again.
    dirty: bool,
}

/// The resident tiles as the walk sees them. Everything counts as visible:
/// the renderer culls the drawn set by the frustum each frame.
struct Resident<'a> {
    shown: &'a HashSet<TileKey>,
    heights: &'a HashMap<TileKey, Heights>,
}

impl traversal::Nodes for Resident<'_> {
    fn resident(&self, key: TileKey) -> bool {
        self.shown.contains(&key)
    }
    fn heights(&self, key: TileKey) -> Heights {
        self.heights.get(&key).copied().unwrap_or((0.0, 0.0))
    }
    fn visible(&self, _: Bounds) -> bool {
        true
    }
}

fn heights_of(mesh: &[LodVertex]) -> Heights {
    mesh.iter().fold((f32::MAX, f32::MIN), |(low, high), v| {
        (low.min(v.pos[1]), high.max(v.pos[1]))
    })
}

/// The far-LOD state of a session.
pub struct FarView {
    /// Far view distance in blocks (0: off).
    outer: f64,
    /// Full-data distance in blocks (where the rings start).
    inner: f64,
    /// Block state → RGBA8 color (shared with meshing jobs).
    colors: Arc<Vec<crate::textures::LodColors>>,
    center: Option<(i32, i32)>,
    needed: Vec<TileKey>,
    needed_set: HashSet<TileKey>,
    pending: HashMap<TileKey, Instant>,
    /// Tiles to mesh, and whether each came from the server (written to
    /// the disk cache) or from the cache.
    received: VecDeque<(LodTile, bool)>,
    shown: HashSet<TileKey>,
    /// Shown tiles edits changed (T1-43): asked for again, drawn until the
    /// new one is meshed.
    stale: HashSet<TileKey>,
    /// Shown tiles no longer needed, kept (since when) until the needed
    /// tiles over their square are shown, so a zoom or a ring change never
    /// opens a hole (T1-33).
    retiring: HashMap<TileKey, Instant>,
    /// The zoom cone the rings were last refined for.
    cone: Option<ViewCone>,
    /// Meshes and removals for the renderer.
    changes: Vec<(TileKey, Option<Vec<LodVertex>>)>,
    scratch: Vec<LodVertex>,
    /// Tiles handed to workers and not back yet.
    meshing: HashSet<TileKey>,
    /// Meshes from workers: (generation, tile, vertices, heights).
    meshed_tx: Sender<(u64, TileKey, Vec<LodVertex>, Heights)>,
    meshed_rx: Receiver<(u64, TileKey, Vec<LodVertex>, Heights)>,
    /// `None`: the rings decide which tiles are held.
    selecting: Option<Selecting>,
    /// Heights of the meshed tiles, for the walk.
    heights: HashMap<TileKey, Heights>,
    /// Bumped by [`Self::clear`]: meshes of an older generation are dropped.
    generation: u64,
    /// The disk cache of this world and dimension (T1-60).
    cache: Option<Arc<crate::far_cache::FarCache>>,
    /// Needed tiles already looked up in the cache.
    cache_tried: HashSet<TileKey>,
    /// Cache lookups on workers and not back yet.
    cache_loads: usize,
    /// Tiles read from the cache: (generation, key, tile if found).
    cached_tx: Sender<(u64, TileKey, Option<LodTile>)>,
    cached_rx: Receiver<(u64, TileKey, Option<LodTile>)>,
    /// Tiles shown from the disk cache so far (statistics).
    pub cache_hits: u64,
    /// Tiles looked up in the disk cache so far (statistics): whether or
    /// not the server's copy was faster.
    pub cache_lookups: u64,
    /// Tiles meshed so far (statistics).
    pub meshed: u64,
}

impl FarView {
    /// Off until [`Self::set_distance`]; rings start at `inner_chunks`.
    #[must_use]
    pub fn new(inner_chunks: i32) -> Self {
        let (meshed_tx, meshed_rx) = channel();
        let (cached_tx, cached_rx) = channel();
        Self {
            outer: 0.0,
            inner: f64::from(inner_chunks.max(1) * 16),
            colors: Arc::new(Vec::new()),
            center: None,
            needed: Vec::new(),
            needed_set: HashSet::new(),
            pending: HashMap::new(),
            received: VecDeque::new(),
            shown: HashSet::new(),
            stale: HashSet::new(),
            retiring: HashMap::new(),
            cone: None,
            changes: Vec::new(),
            scratch: Vec::new(),
            meshing: HashSet::new(),
            meshed_tx,
            meshed_rx,
            selecting: None,
            heights: HashMap::new(),
            generation: 0,
            cache: None,
            cache_tried: HashSet::new(),
            cache_loads: 0,
            cached_tx,
            cached_rx,
            cache_hits: 0,
            cache_lookups: 0,
            meshed: 0,
        }
    }

    /// The far view distance in chunks (0 turns it off).
    pub fn set_distance(&mut self, chunks: u32) {
        let outer = f64::from(chunks) * 16.0;
        if outer != self.outer {
            self.outer = outer;
            self.center = None;
        }
    }

    /// Where the rings start: the full-data render distance in chunks
    /// (T1-30, it changes with the render distance slider).
    pub fn set_inner(&mut self, chunks: i32) {
        let inner = f64::from(chunks.max(1) * 16);
        if inner != self.inner {
            self.inner = inner;
            self.center = None;
        }
    }

    /// Holds and draws tiles by screen-space error (T1-61) instead of the
    /// rings; `None` returns to the rings. In this mode the zoom cone is not
    /// used: `detail` carries the field of view.
    pub fn set_selection(&mut self, detail: Option<Detail>) {
        if self.selecting.as_ref().map(|s| s.detail) == detail {
            return;
        }
        self.selecting = detail.map(|detail| Selecting {
            detail,
            result: Selection::default(),
            dirty: true,
        });
        self.center = None;
    }

    /// The tiles to draw when tiles are selected by screen-space error
    /// (`None`: draw every resident one).
    #[must_use]
    pub fn selection(&self) -> Option<&[TileKey]> {
        self.selecting.as_ref().map(|s| s.result.draw.as_slice())
    }

    /// The far view distance in blocks (0: off).
    #[must_use]
    pub fn distance(&self) -> f64 {
        self.outer
    }

    /// Block colors (top and side RGBA8 by state id) for the meshes; meshed tiles keep
    /// their colors until they are meshed again.
    pub fn set_colors(&mut self, colors: Vec<crate::textures::LodColors>) {
        self.colors = Arc::new(colors);
    }

    /// Drops every tile (a travel to another dimension).
    pub fn clear(&mut self) {
        for k in self.shown.drain() {
            self.changes.push((k, None));
        }
        for (k, _) in self.retiring.drain() {
            self.changes.push((k, None));
        }
        self.received.clear();
        self.heights.clear();
        if let Some(s) = &mut self.selecting {
            s.result = Selection::default();
            s.dirty = true;
        }
        self.pending.clear();
        self.stale.clear();
        self.meshing.clear();
        self.cache_tried.clear();
        self.cache_loads = 0;
        self.generation += 1;
        self.center = None;
    }

    /// Sets the disk cache for the current world and dimension (`None`: no
    /// cache). Used with a job pool only: reads and writes run on workers.
    pub fn set_cache(&mut self, cache: Option<crate::far_cache::FarCache>) {
        self.cache = cache.map(Arc::new);
        self.cache_tried.clear();
    }

    /// Edits changed these tiles on the server (T1-43): the shown ones are
    /// asked for again and stay drawn until the new mesh replaces them.
    pub fn stale(&mut self, keys: &[TileKey]) {
        for k in keys {
            if self.shown.contains(k) {
                self.stale.insert(*k);
            }
        }
    }

    /// A tile arrived from the server.
    pub fn receive(&mut self, tile: LodTile) {
        self.pending.remove(&tile.key);
        if self.needed_set.contains(&tile.key) {
            self.received.push_back((tile, true));
        }
    }

    /// One frame: recompute the rings when the player moved or the zoom
    /// cone (`cone`, T1-33: finer tiles where a zoomed view looks) changed,
    /// retire tiles no longer needed, ask for missing ones (passed to
    /// `request`, nearest first), mesh received tiles: on `pool`'s
    /// background workers, or inline within the budget without one.
    pub fn update(
        &mut self,
        pos: [f64; 2],
        cone: Option<ViewCone>,
        pool: Option<&JobPool>,
        mut request: impl FnMut(&[TileKey]),
    ) {
        let step = lod::tile_blocks(1) / 4;
        let cell = (
            (pos[0] as i32).div_euclid(step),
            (pos[1] as i32).div_euclid(step),
        );
        let cone = cone.filter(|_| self.selecting.is_none());
        let cone_moved = match (&self.cone, &cone) {
            (None, None) => false,
            (Some(a), Some(b)) => {
                let cos = a.dir[0] * b.dir[0] + a.dir[1] * b.dir[1];
                a.levels != b.levels || cos < (b.half_angle / 3.0).cos()
            }
            _ => true,
        };
        let moved = self.center != Some(cell) || cone_moved;
        if moved || self.selecting.as_ref().is_some_and(|s| s.dirty) {
            self.center = Some(cell);
            self.cone = cone;
            match &mut self.selecting {
                Some(s) => {
                    s.dirty = false;
                    // The walk measures from the middle of the cell, at the
                    // height of the ground.
                    let mid = |c: i32| (c * step + step / 2) as f32;
                    let eye = [mid(cell.0), 64.0, mid(cell.1)];
                    let nodes = Resident {
                        shown: &self.shown,
                        heights: &self.heights,
                    };
                    let radius = self.outer as f32;
                    traversal::select(eye, s.detail, radius, &nodes, &mut s.result);
                    self.needed.clone_from(&s.result.wanted);
                    // Nearest first; at one distance, coarse first.
                    self.needed.sort_by_key(|k| {
                        let ((x, z), size) = (k.origin(), lod::tile_blocks(k.level));
                        let off = |lo: i32, p: f32| {
                            (lo as f32 - p).max(p - (lo + size) as f32).max(0.0) as i64
                        };
                        let (dx, dz) = (off(x, eye[0]), off(z, eye[2]));
                        (dx * dx + dz * dz, u8::MAX - k.level)
                    });
                }
                None => {
                    ring_tiles(pos[0], pos[1], self.inner, self.outer, &mut self.needed);
                    if let Some(c) = &self.cone {
                        refine_in_view(pos[0], pos[1], c, &mut self.needed);
                    }
                }
            }
            self.apply_needed();
        }
        self.retire();
        // Requests, nearest first, while there is room.
        let now = Instant::now();
        self.pending.retain(|_, at| now.duration_since(*at) < RETRY);
        let mut ask: Vec<TileKey> = Vec::new();
        for k in &self.needed {
            if self.pending.len() + ask.len() >= MAX_PENDING {
                break;
            }
            if (!self.shown.contains(k) || self.stale.contains(k))
                && !self.pending.contains_key(k)
                && !self.meshing.contains(k)
                && !self.received.iter().any(|t| t.0.key == *k)
            {
                ask.push(*k);
            }
        }
        for chunk in ask.chunks(protocol::MAX_LOD_REQUEST) {
            request(chunk);
        }
        for k in ask {
            self.stale.remove(&k);
            self.pending.insert(k, now);
        }
        match pool {
            Some(pool) => self.mesh_on_workers(pool),
            None => self.mesh_inline(),
        }
    }

    /// Retires the shown tiles that are no longer needed and forgets work
    /// for them.
    fn apply_needed(&mut self) {
        self.needed_set.clear();
        self.needed_set.extend(self.needed.iter().copied());
        let now = Instant::now();
        let gone: Vec<TileKey> = self
            .shown
            .iter()
            .copied()
            .filter(|k| !self.needed_set.contains(k))
            .collect();
        for k in gone {
            self.shown.remove(&k);
            self.retiring.insert(k, now);
        }
        // A retiring tile needed again is simply shown again.
        let back: Vec<TileKey> = self
            .retiring
            .keys()
            .copied()
            .filter(|k| self.needed_set.contains(k))
            .collect();
        for k in back {
            self.retiring.remove(&k);
            self.shown.insert(k);
        }
        self.pending.retain(|k, _| self.needed_set.contains(k));
        self.stale.retain(|k| self.shown.contains(k));
        self.received.retain(|t| self.needed_set.contains(&t.0.key));
        self.cache_tried.retain(|k| self.needed_set.contains(k));
        self.heights
            .retain(|k, _| self.shown.contains(k) || self.retiring.contains_key(k));
    }

    /// A tile has a mesh now: it is drawn, and the walk sees it.
    fn show(&mut self, key: TileKey, vertices: Vec<LodVertex>, heights: Heights) {
        self.shown.insert(key);
        self.heights.insert(key, heights);
        self.changes.push((key, Some(vertices)));
        self.meshed += 1;
        if let Some(s) = &mut self.selecting {
            s.dirty = true;
        }
    }

    /// Hands received tiles to background workers and collects finished
    /// meshes of tiles still needed.
    fn mesh_on_workers(&mut self, pool: &JobPool) {
        self.read_cache(pool);
        while let Ok((generation, key, vertices, heights)) = self.meshed_rx.try_recv() {
            if generation != self.generation || !self.meshing.remove(&key) {
                continue;
            }
            if self.needed_set.contains(&key) {
                self.show(key, vertices, heights);
            }
        }
        while self.meshing.len() < MAX_MESHING {
            let Some(tile) = self.received.pop_front() else {
                break;
            };
            let (tile, from_server) = tile;
            if !self.meshing.insert(tile.key) {
                // A newer copy while one is meshed (an edit, or the server's
                // copy of a cached tile): mesh it after.
                self.received.push_front((tile, from_server));
                break;
            }
            let (colors, tx, generation) = (
                Arc::clone(&self.colors),
                self.meshed_tx.clone(),
                self.generation,
            );
            let cache = self.cache.clone().filter(|_| from_server);
            pool.submit(Priority::Background, CancelToken::new(), move |_| {
                if let Some(c) = cache {
                    // A failed write only costs a round trip next time.
                    let _ = c.store(&tile);
                }
                let mut out = Vec::new();
                mesh_tile(&tile, |b| color_of(&colors, b), &mut out);
                // The session may be gone: nothing to deliver to then.
                let heights = heights_of(&out);
                let _ = tx.send((generation, tile.key, out, heights));
            });
        }
    }

    /// Looks needed tiles that are not shown up in the disk cache, on
    /// workers, and queues the hits for meshing. The server is asked for
    /// them as usual: its copy replaces the cached one when it arrives.
    fn read_cache(&mut self, pool: &JobPool) {
        /// Lookups on workers at once, at most.
        const MAX_LOADS: usize = 32;
        while let Ok((generation, key, tile)) = self.cached_rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.cache_loads = self.cache_loads.saturating_sub(1);
            let Some(tile) = tile else { continue };
            let busy = self.shown.contains(&key)
                || self.meshing.contains(&key)
                || self.received.iter().any(|t| t.0.key == key);
            if self.needed_set.contains(&key) && !busy {
                self.cache_hits += 1;
                self.received.push_back((tile, false));
            }
        }
        let Some(cache) = &self.cache else { return };
        for k in &self.needed {
            if self.cache_loads >= MAX_LOADS {
                break;
            }
            if self.shown.contains(k) || self.meshing.contains(k) || !self.cache_tried.insert(*k) {
                continue;
            }
            let (cache, tx, generation, key) = (
                Arc::clone(cache),
                self.cached_tx.clone(),
                self.generation,
                *k,
            );
            self.cache_loads += 1;
            self.cache_lookups += 1;
            pool.submit(Priority::Background, CancelToken::new(), move |_| {
                let _ = tx.send((generation, key, cache.load(key)));
            });
        }
    }

    /// Meshes received tiles on this thread within [`MESH_BUDGET`].
    fn mesh_inline(&mut self) {
        let start = Instant::now();
        while start.elapsed() < MESH_BUDGET {
            let Some((tile, _)) = self.received.pop_front() else {
                break;
            };
            let colors = &self.colors;
            mesh_tile(&tile, |b| color_of(colors, b), &mut self.scratch);
            let mesh = self.scratch.clone();
            self.show(tile.key, mesh, heights_of(&self.scratch));
        }
    }

    /// Removes the retiring tiles whose square the shown needed tiles cover
    /// (or that waited too long, or that nothing needed overlaps).
    fn retire(&mut self) {
        if self.retiring.is_empty() {
            return;
        }
        let now = Instant::now();
        let (needed, shown) = (&self.needed, &self.shown);
        let done: Vec<TileKey> = self
            .retiring
            .iter()
            .filter(|(k, since)| {
                now.duration_since(**since) >= RETIRE_MAX
                    || !needed
                        .iter()
                        .any(|n| overlaps(**k, *n) && !shown.contains(n))
            })
            .map(|(k, _)| *k)
            .collect();
        for k in done {
            self.retiring.remove(&k);
            self.changes.push((k, None));
        }
    }

    /// Hands the renderer the meshes and removals since the last call.
    pub fn take_changes(&mut self, mut f: impl FnMut(LodChange<'_>)) {
        for (k, mesh) in self.changes.drain(..) {
            let k = FarKey::Tile(k);
            match &mesh {
                Some(v) => f(LodChange::Mesh(k, v)),
                None => f(LodChange::Remove(k)),
            }
        }
    }

    /// Tiles shown, needed and in flight (debug overlay).
    #[must_use]
    pub fn counts(&self) -> (usize, usize, usize) {
        (self.shown.len(), self.needed.len(), self.pending.len())
    }
}

/// A block state's far colors (mid gray for unknown states).
pub(crate) fn color_of(colors: &[crate::textures::LodColors], state: u16) -> [u32; 2] {
    colors
        .get(usize::from(state))
        .copied()
        .unwrap_or([0xff80_8080; 2])
}

/// Whether two tiles' squares overlap.
fn overlaps(a: TileKey, b: TileKey) -> bool {
    let ((ax, az), sa) = (a.origin(), lod::tile_blocks(a.level));
    let ((bx, bz), sb) = (b.origin(), lod::tile_blocks(b.level));
    ax < bx + sb && bx < ax + sa && az < bz + sb && bz < az + sa
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_nearest_first_meshes_arrivals_and_drops_what_falls_out() {
        let mut far = FarView::new(12);
        let mut asked = Vec::new();
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert!(asked.is_empty(), "off by default");
        far.set_distance(256);
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), MAX_PENDING, "as many as fit in flight");
        assert_eq!(asked[0].level, 1, "nearest first");
        // Nothing more while all are pending.
        let before = asked.len();
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), before);
        // An answer is meshed and handed over; room for one more request.
        let key = asked[0];
        far.receive(LodTile::sample(key, |_, _| (64, 1)));
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), before + 1);
        let mut meshes = 0;
        far.take_changes(|c| {
            meshes += usize::from(
                matches!(c, LodChange::Mesh(FarKey::Tile(k), v) if k == key && !v.is_empty()),
            )
        });
        assert_eq!(meshes, 1);
        // Far away, the tile is no longer needed: removed.
        far.update([100_000.0, 0.0], None, None, |_| {});
        let mut removed = false;
        far.take_changes(|c| {
            removed |= matches!(c, LodChange::Remove(FarKey::Tile(k)) if k == key)
        });
        assert!(removed);
        // A tile nobody needs is ignored.
        far.receive(LodTile::sample(key, |_, _| (64, 1)));
        far.update([100_000.0, 0.0], None, None, |_| {});
        let mut any = false;
        far.take_changes(|c| any |= matches!(c, LodChange::Mesh(..)));
        assert!(!any);
    }

    /// T1-60: with a job pool, tiles are meshed on workers and handed over
    /// like inline meshes; meshes from before a `clear` are dropped.
    #[test]
    fn workers_mesh_tiles_and_a_clear_drops_old_work() {
        let pool = JobPool::new(2).expect("pool");
        let mut far = FarView::new(12);
        far.set_distance(64);
        let mut asked = Vec::new();
        far.update([0.0, 0.0], None, Some(&pool), |t| {
            asked.extend_from_slice(t)
        });
        let key = asked[0];
        far.receive(LodTile::sample(key, |_, _| (64, 1)));
        let start = Instant::now();
        let mut got = false;
        while !got {
            assert!(start.elapsed() < Duration::from_secs(10), "meshed in time");
            far.update([0.0, 0.0], None, Some(&pool), |_| {});
            far.take_changes(|c| {
                got |=
                    matches!(c, LodChange::Mesh(FarKey::Tile(k), v) if k == key && !v.is_empty());
            });
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(far.shown.contains(&key));
        assert!(far.meshing.is_empty());
        // A tile handed to a worker, then a travel: its mesh is not shown.
        let other = asked[1];
        far.receive(LodTile::sample(other, |_, _| (64, 1)));
        far.update([0.0, 0.0], None, Some(&pool), |_| {});
        assert!(far.meshing.contains(&other));
        far.clear();
        std::thread::sleep(Duration::from_millis(200));
        far.update([0.0, 0.0], None, Some(&pool), |_| {});
        let mut shown_other = false;
        far.take_changes(|c| {
            shown_other |= matches!(c, LodChange::Mesh(FarKey::Tile(k), _) if k == other)
        });
        assert!(!shown_other, "work from before the clear is dropped");
    }

    /// T1-60: tiles from the server are written to the disk cache; a new
    /// far view with the same cache shows them before any answer, and still
    /// asks the server (whose copy replaces the cached one).
    #[test]
    fn cached_tiles_show_before_the_server_answers() {
        let dir = std::env::temp_dir().join(format!("far-view-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = || Some(crate::far_cache::FarCache::new(dir.clone(), 9));
        let pool = JobPool::new(2).expect("pool");
        let wait = |far: &mut FarView, key: TileKey| {
            let start = Instant::now();
            loop {
                assert!(start.elapsed() < Duration::from_secs(10), "shown in time");
                far.update([0.0, 0.0], None, Some(&pool), |_| {});
                let mut got = false;
                far.take_changes(|c| {
                    got |= matches!(c, LodChange::Mesh(FarKey::Tile(k), _) if k == key)
                });
                if got {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let mut first = FarView::new(12);
        first.set_cache(cache());
        first.set_distance(64);
        let mut asked = Vec::new();
        first.update([0.0, 0.0], None, Some(&pool), |t| {
            asked.extend_from_slice(t)
        });
        let key = asked[0];
        first.receive(LodTile::sample(key, |_, _| (70, 1)));
        wait(&mut first, key);
        assert_eq!(first.cache_hits, 0);

        let mut again = FarView::new(12);
        again.set_cache(cache());
        again.set_distance(64);
        let mut asked_again = Vec::new();
        again.update([0.0, 0.0], None, Some(&pool), |t| {
            asked_again.extend_from_slice(t)
        });
        assert!(asked_again.contains(&key), "the server is still asked");
        wait(&mut again, key);
        assert_eq!(again.cache_hits, 1, "shown from the cache, no answer yet");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T1-43: a shown tile edits changed is asked for again and stays drawn
    /// until the new one replaces it; tiles not shown are ignored.
    #[test]
    fn stale_tiles_are_asked_again_without_a_hole() {
        let mut far = FarView::new(12);
        far.set_distance(64);
        // Answer every request until all needed tiles are shown.
        for _ in 0..32 {
            let mut asked = Vec::new();
            far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
            for k in asked {
                far.receive(LodTile::sample(k, |_, _| (64, 1)));
            }
        }
        far.update([0.0, 0.0], None, None, |_| {});
        far.take_changes(|_| {});
        let key = far.needed[0];
        assert!(far.shown.contains(&key));
        let unknown = TileKey {
            level: 5,
            x: 900,
            z: 900,
        };
        far.stale(&[key, unknown]);
        let mut asked = Vec::new();
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert_eq!(asked, vec![key], "only the shown stale tile is asked again");
        let mut removed = false;
        far.take_changes(|c| removed |= matches!(c, LodChange::Remove(_)));
        assert!(!removed, "the old mesh stays while the new one comes");
        far.receive(LodTile::sample(key, |_, _| (90, 1)));
        far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), 1, "asked once");
        let mut replaced = false;
        far.take_changes(|c| {
            replaced |= matches!(c, LodChange::Mesh(FarKey::Tile(k), _) if k == key)
        });
        assert!(replaced);
    }

    /// Answers every request and checks, each frame, that the drawn tiles
    /// cover each sampled point of `covered` around `pos` exactly once.
    fn settle(far: &mut FarView, pos: [f64; 2], covered: f64) -> usize {
        let mut frames = 0;
        loop {
            let mut asked = Vec::new();
            far.update(pos, None, None, |t| asked.extend_from_slice(t));
            for k in &asked {
                far.receive(LodTile::sample(*k, |_, _| (64, 1)));
            }
            far.take_changes(|_| {});
            if covered > 0.0 {
                let draw = far.selection().expect("selecting");
                for i in -4..4 {
                    for j in -4..4 {
                        let x = pos[0] + f64::from(i) * covered / 4.0 + 3.0;
                        let z = pos[1] + f64::from(j) * covered / 4.0 + 5.0;
                        let owners = draw
                            .iter()
                            .filter(|k| {
                                let ((ax, az), s) = (k.origin(), lod::tile_blocks(k.level));
                                let inside =
                                    |a: i32, p: f64| p >= f64::from(a) && p < f64::from(a + s);
                                inside(ax, x) && inside(az, z)
                            })
                            .count();
                        assert_eq!(owners, 1, "({x}, {z}) at frame {frames}");
                        assert!(draw.iter().all(|k| far.shown.contains(k)));
                    }
                }
            }
            frames += 1;
            assert!(frames < 1000, "settles");
            // The tiles meshed in this frame are walked in the next one.
            let walked = far.selecting.as_ref().is_none_or(|s| !s.dirty);
            if walked && asked.is_empty() && far.received.is_empty() && far.pending.is_empty() {
                return frames;
            }
        }
    }

    /// T1-61: tiles held and drawn by screen-space error: the drawn set has
    /// no holes while finer tiles arrive or the player moves, and going back
    /// to the rings works.
    #[test]
    fn selection_covers_without_holes_while_loading_and_moving() {
        let detail = Detail {
            focal_px: 771.0,
            node_px: 512.0,
        };
        let mut far = FarView::new(12);
        far.set_distance(256);
        far.set_selection(Some(detail));
        // The roots first; then there is never a hole.
        settle(&mut far, [0.0, 0.0], 0.0);
        let finest = far.selection().expect("selecting");
        assert!(finest.iter().any(|k| k.level == 1));
        assert_eq!(far.shown, far.needed_set);
        for step in 1..6 {
            settle(&mut far, [f64::from(step) * 300.0, 0.0], 3000.0);
            assert_eq!(far.shown, far.needed_set);
        }
        far.set_selection(None);
        assert!(far.selection().is_none());
        settle(&mut far, [1500.0, 0.0], 0.0);
        assert_eq!(far.shown, far.needed_set);
    }

    /// Zooming in swaps the tiles ahead for finer ones, but each coarse tile
    /// stays drawn until the finer ones over it arrive.
    #[test]
    fn a_zoom_keeps_coarse_tiles_until_the_fine_ones_arrive() {
        let mut far = FarView::new(4);
        far.set_distance(64);
        let mut asked = Vec::new();
        // Answer everything: all rings shown.
        for _ in 0..20 {
            asked.clear();
            far.update([0.0, 0.0], None, None, |t| asked.extend_from_slice(t));
            for k in &asked {
                far.receive(LodTile::sample(*k, |_, _| (64, 1)));
            }
        }
        far.update([0.0, 0.0], None, None, |_| {});
        far.take_changes(|_| {});
        let coarse: Vec<TileKey> = far.shown.iter().copied().filter(|k| k.level > 1).collect();
        assert!(!coarse.is_empty());
        let cone = ViewCone {
            dir: [0.0, -1.0],
            half_angle: 0.2,
            levels: 2,
        };
        asked.clear();
        far.update([0.0, 0.0], Some(cone), None, |t| asked.extend_from_slice(t));
        assert!(!asked.is_empty(), "finer tiles ahead are asked for");
        let mut removed = 0;
        far.take_changes(|c| removed += usize::from(matches!(c, LodChange::Remove(_))));
        assert_eq!(removed, 0, "nothing removed before the fine tiles arrive");
        assert!(!far.retiring.is_empty());
        for _ in 0..40 {
            for k in &asked {
                far.receive(LodTile::sample(*k, |_, _| (64, 1)));
            }
            asked.clear();
            far.update([0.0, 0.0], Some(cone), None, |t| asked.extend_from_slice(t));
        }
        far.take_changes(|c| removed += usize::from(matches!(c, LodChange::Remove(_))));
        assert!(removed > 0, "the coarse tiles go once covered");
        assert!(far.retiring.is_empty());
    }
}
