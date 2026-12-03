//! Far LOD on the client (T1-28, `docs/architecture/lod.md`, "Far LOD from
//! height tiles"): which height tiles the rings around the player need,
//! asking the server for them, meshing what arrives within a time budget,
//! and handing meshes and removals to the renderer. The client never
//! generates terrain (ADR-0011).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use lod::{LodTile, LodVertex, TileKey, mesh_tile, ring_tiles};

/// Tiles asked for and not yet received, at most.
const MAX_PENDING: usize = 48;
/// A request not answered this long is asked again.
const RETRY: Duration = Duration::from_secs(10);
/// Main-thread time per frame for meshing received tiles.
const MESH_BUDGET: Duration = Duration::from_micros(1500);

/// What the renderer must do with a tile.
pub enum LodChange<'a> {
    /// Upload (or replace) the tile's mesh.
    Mesh(TileKey, &'a [LodVertex]),
    /// Drop the tile.
    Remove(TileKey),
}

/// The far-LOD state of a session.
pub struct FarView {
    /// Far view distance in blocks (0: off).
    outer: f64,
    /// Full-data distance in blocks (where the rings start).
    inner: f64,
    /// Block state → RGBA8 color.
    colors: Vec<u32>,
    center: Option<(i32, i32)>,
    needed: Vec<TileKey>,
    needed_set: HashSet<TileKey>,
    pending: HashMap<TileKey, Instant>,
    received: VecDeque<LodTile>,
    shown: HashSet<TileKey>,
    /// Meshes and removals for the renderer.
    changes: Vec<(TileKey, Option<Vec<LodVertex>>)>,
    scratch: Vec<LodVertex>,
    /// Tiles meshed so far (statistics).
    pub meshed: u64,
}

impl FarView {
    /// Off until [`Self::set_distance`]; rings start at `inner_chunks`.
    #[must_use]
    pub fn new(inner_chunks: i32) -> Self {
        Self {
            outer: 0.0,
            inner: f64::from(inner_chunks.max(1) * 16),
            colors: Vec::new(),
            center: None,
            needed: Vec::new(),
            needed_set: HashSet::new(),
            pending: HashMap::new(),
            received: VecDeque::new(),
            shown: HashSet::new(),
            changes: Vec::new(),
            scratch: Vec::new(),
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

    /// The far view distance in blocks (0: off).
    #[must_use]
    pub fn distance(&self) -> f64 {
        self.outer
    }

    /// Block colors (RGBA8 by state id) for the meshes; meshed tiles keep
    /// their colors until they are meshed again.
    pub fn set_colors(&mut self, colors: Vec<u32>) {
        self.colors = colors;
    }

    /// Drops every tile (a travel to another dimension).
    pub fn clear(&mut self) {
        for k in self.shown.drain() {
            self.changes.push((k, None));
        }
        self.received.clear();
        self.pending.clear();
        self.center = None;
    }

    /// A tile arrived from the server.
    pub fn receive(&mut self, tile: LodTile) {
        self.pending.remove(&tile.key);
        if self.needed_set.contains(&tile.key) {
            self.received.push_back(tile);
        }
    }

    /// One frame: recompute the rings when the player moved, drop tiles no
    /// longer needed, ask for missing ones (passed to `request`, nearest
    /// first), mesh received tiles within the budget.
    pub fn update(&mut self, pos: [f64; 2], mut request: impl FnMut(&[TileKey])) {
        let step = lod::tile_blocks(1) / 4;
        let cell = (
            (pos[0] as i32).div_euclid(step),
            (pos[1] as i32).div_euclid(step),
        );
        if self.center != Some(cell) {
            self.center = Some(cell);
            ring_tiles(pos[0], pos[1], self.inner, self.outer, &mut self.needed);
            self.needed_set.clear();
            self.needed_set.extend(self.needed.iter().copied());
            let gone: Vec<TileKey> = self
                .shown
                .iter()
                .copied()
                .filter(|k| !self.needed_set.contains(k))
                .collect();
            for k in gone {
                self.shown.remove(&k);
                self.changes.push((k, None));
            }
            self.pending.retain(|k, _| self.needed_set.contains(k));
            self.received.retain(|t| self.needed_set.contains(&t.key));
        }
        // Requests, nearest first, while there is room.
        let now = Instant::now();
        self.pending.retain(|_, at| now.duration_since(*at) < RETRY);
        let mut ask: Vec<TileKey> = Vec::new();
        for k in &self.needed {
            if self.pending.len() + ask.len() >= MAX_PENDING {
                break;
            }
            if !self.shown.contains(k)
                && !self.pending.contains_key(k)
                && !self.received.iter().any(|t| t.key == *k)
            {
                ask.push(*k);
            }
        }
        for chunk in ask.chunks(protocol::MAX_LOD_REQUEST) {
            request(chunk);
        }
        for k in ask {
            self.pending.insert(k, now);
        }
        // Mesh what arrived.
        let start = Instant::now();
        while start.elapsed() < MESH_BUDGET {
            let Some(tile) = self.received.pop_front() else {
                break;
            };
            let colors = &self.colors;
            mesh_tile(
                &tile,
                |b| colors.get(usize::from(b)).copied().unwrap_or(0xff80_8080),
                &mut self.scratch,
            );
            self.shown.insert(tile.key);
            self.changes.push((tile.key, Some(self.scratch.clone())));
            self.meshed += 1;
        }
    }

    /// Hands the renderer the meshes and removals since the last call.
    pub fn take_changes(&mut self, mut f: impl FnMut(LodChange<'_>)) {
        for (k, mesh) in self.changes.drain(..) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_nearest_first_meshes_arrivals_and_drops_what_falls_out() {
        let mut far = FarView::new(12);
        let mut asked = Vec::new();
        far.update([0.0, 0.0], |t| asked.extend_from_slice(t));
        assert!(asked.is_empty(), "off by default");
        far.set_distance(256);
        far.update([0.0, 0.0], |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), MAX_PENDING, "as many as fit in flight");
        assert_eq!(asked[0].level, 1, "nearest first");
        // Nothing more while all are pending.
        let before = asked.len();
        far.update([0.0, 0.0], |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), before);
        // An answer is meshed and handed over; room for one more request.
        let key = asked[0];
        far.receive(LodTile::sample(key, |_, _| (64, 1)));
        far.update([0.0, 0.0], |t| asked.extend_from_slice(t));
        assert_eq!(asked.len(), before + 1);
        let mut meshes = 0;
        far.take_changes(|c| {
            meshes += usize::from(matches!(c, LodChange::Mesh(k, v) if k == key && !v.is_empty()))
        });
        assert_eq!(meshes, 1);
        // Far away, the tile is no longer needed: removed.
        far.update([100_000.0, 0.0], |_| {});
        let mut removed = false;
        far.take_changes(|c| removed |= matches!(c, LodChange::Remove(k) if k == key));
        assert!(removed);
        // A tile nobody needs is ignored.
        far.receive(LodTile::sample(key, |_, _| (64, 1)));
        far.update([100_000.0, 0.0], |_| {});
        let mut any = false;
        far.take_changes(|c| any |= matches!(c, LodChange::Mesh(..)));
        assert!(!any);
    }
}
