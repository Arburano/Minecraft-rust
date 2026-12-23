//! Voxel LOD sections on the client (T1-59 part 2, ADR-0023;
//! `docs/architecture/lod.md`, "Voxel LOD sections"): which squares around
//! the player are drawn from sections, asking the server for them, meshing
//! each square on the job pool's background workers, and handing meshes
//! and removals to the renderer. The client never generates terrain
//! (ADR-0011).
//!
//! A square ([`lod::SquareKey`], 256 × 256 blocks) is drawn from sections
//! at one level, the one the rings give its center ([`lod::ring_squares`]),
//! and as one mesh. It is handed over from the height tiles only as a
//! whole (ADR-0023 decision 6, one owner per square): once every section
//! it asks for arrived and its mesh is made. The server answers a complete
//! section that is all air with an empty one; a section whose columns are
//! not all in yet gets no answer, and is asked again. The height tiles
//! stay loaded under a square: the far pass hides them there, so a square
//! that loses its sections (a ring change, a travel) shows its tiles again
//! at once, without a hole.
//!
//! Meshing runs on the job pool's background workers when the session has
//! one (T1-60); without one (tests) a square is meshed on this thread, one
//! section per update within a time budget.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use engine_core::jobs::{CancelToken, JobPool, Priority};
use lod::{
    FarKey, LodSection, LodVertex, SQUARE_BLOCKS, SectionKey, SectionMesh, SectionStyle, SquareKey,
    ring_squares,
};

use crate::far::{LodChange, color_of};

/// Section keys asked for and not answered, at most.
const MAX_PENDING: usize = 1024;
/// Of them in one square at most: a square the server cannot answer yet
/// does not hold the others back.
const MAX_PER_SQUARE: usize = 128;
/// A request not answered this long is asked again.
const RETRY: Duration = Duration::from_secs(10);
/// Squares meshed on workers at once, at most.
const MAX_MESHING: usize = 8;
/// This thread's time per update for meshing without a job pool.
const MESH_BUDGET: Duration = Duration::from_micros(1500);
/// The rings are recomputed when the player crosses into another cell of
/// this many blocks (as the tiles').
const CELL: i32 = 32;

type SquarePos = (i32, i32);

/// A square handed to a meshing job: which one, the version of its
/// sections, and them.
type Job = (SquareKey, u32, Vec<Arc<LodSection>>);

/// One square's state.
#[derive(Default)]
struct Square {
    /// The level the rings give the square; `None`: it left the rings.
    wanted: Option<u8>,
    /// The level whose mesh the renderer draws.
    owned: Option<u8>,
    /// The level and version of the mesh shown.
    meshed: Option<(u8, u32)>,
    /// Keys of `wanted` not known to be held (held ones are taken out as
    /// the list is scanned).
    missing: Vec<SectionKey>,
    /// Keys of `wanted` not held.
    left: usize,
    /// Bumped whenever a section of `wanted` comes or goes.
    version: u32,
    /// `MAX_PER_SQUARE` of its keys are asked and unanswered: it is not
    /// scanned again until one of them is answered.
    blocked: bool,
}

/// A square meshed on this thread, one section per update (no job pool).
struct InlineSquare {
    key: SquareKey,
    version: u32,
    sections: Vec<Arc<LodSection>>,
    next: usize,
    out: Vec<LodVertex>,
    buf: Vec<LodVertex>,
    mesher: SectionMesh,
}

/// The voxel LOD state of a session: which squares are drawn from
/// sections.
pub struct VoxelView {
    outer: f64,
    inner: f64,
    /// Block state → RGBA8 colors (shared with meshing jobs).
    colors: Arc<Vec<crate::textures::LodColors>>,
    /// Block state → whether it blocks the view (shared with meshing jobs).
    opaque: Arc<Vec<bool>>,
    /// The world's height in sections, and its lowest block.
    height: i32,
    bottom: i32,
    /// The player's square: the far pass's mask is laid out around it.
    center: Option<SquarePos>,
    cell: Option<(i32, i32)>,
    needed: Vec<SquareKey>,
    seen: HashSet<SquarePos>,
    squares: HashMap<SquarePos, Square>,
    held: HashMap<SectionKey, Arc<LodSection>>,
    pending: HashMap<SectionKey, Instant>,
    /// Keys that were asked when the server said they changed: the answer
    /// may be older than the change, so it is taken and asked for again.
    tainted: HashSet<SectionKey>,
    /// Squares on the workers: the level and version they mesh.
    meshing: HashMap<SquarePos, (u8, u32)>,
    meshed_tx: Sender<(u64, SquareKey, u32, Vec<LodVertex>)>,
    meshed_rx: Receiver<(u64, SquareKey, u32, Vec<LodVertex>)>,
    /// Bumped by [`Self::clear`]: meshes of an older generation are dropped.
    generation: u64,
    changes: Vec<(FarKey, Option<Vec<LodVertex>>)>,
    /// The squares drawn from sections changed, or the player's square
    /// did: the far pass's mask must be written again.
    mask_dirty: bool,
    inline: Option<InlineSquare>,
    /// Scratch: keys to ask, squares that left the rings, and squares to mesh.
    ask: Vec<SectionKey>,
    gone: Vec<(SquarePos, Option<u8>, Option<u8>)>,
    jobs: Vec<Option<Job>>,
    /// Squares meshed so far (statistics).
    pub meshed: u64,
}

impl VoxelView {
    /// Off until [`Self::set_distance`]; rings start at `inner_chunks`.
    #[must_use]
    pub fn new(inner_chunks: i32) -> Self {
        let (meshed_tx, meshed_rx) = channel();
        Self {
            outer: 0.0,
            inner: f64::from(inner_chunks.max(1) * 16),
            colors: Arc::new(Vec::new()),
            opaque: Arc::new(Vec::new()),
            height: 0,
            bottom: 0,
            center: None,
            cell: None,
            needed: Vec::new(),
            seen: HashSet::new(),
            squares: HashMap::new(),
            held: HashMap::new(),
            pending: HashMap::new(),
            tainted: HashSet::new(),
            meshing: HashMap::new(),
            meshed_tx,
            meshed_rx,
            generation: 0,
            changes: Vec::new(),
            mask_dirty: false,
            inline: None,
            ask: Vec::new(),
            gone: Vec::new(),
            jobs: Vec::new(),
            meshed: 0,
        }
    }

    /// The far view distance in chunks (0 turns it off).
    pub fn set_distance(&mut self, chunks: u32) {
        let outer = f64::from(chunks) * 16.0;
        if outer != self.outer {
            self.outer = outer;
            self.cell = None;
        }
    }

    /// Where the rings start: the full-data render distance in chunks
    /// (T1-30).
    pub fn set_inner(&mut self, chunks: i32) {
        let inner = f64::from(chunks.max(1) * 16);
        if inner != self.inner {
            self.inner = inner;
            self.cell = None;
        }
    }

    /// Block colors (top and side RGBA8 by state id) for the meshes.
    pub fn set_colors(&mut self, colors: Vec<crate::textures::LodColors>) {
        self.colors = Arc::new(colors);
    }

    /// Which block states block the view (by state id), for the meshes.
    pub fn set_opaque(&mut self, opaque: Vec<bool>) {
        self.opaque = Arc::new(opaque);
    }

    /// The world the player is in. Another one than before (a travel):
    /// everything of the old goes.
    pub fn set_bounds(&mut self, bounds: world::WorldBounds) {
        let (height, bottom) = (
            i32::try_from(bounds.section_count).unwrap_or(i32::MAX),
            bounds.min_section_y * world::SECTION_SIZE,
        );
        if (height, bottom) != (self.height, self.bottom) {
            if self.height > 0 {
                self.clear();
            }
            (self.height, self.bottom) = (height, bottom);
            self.cell = None;
        }
    }

    /// Drops every square (a travel to another dimension).
    pub fn clear(&mut self) {
        for (p, sq) in &self.squares {
            if let Some(level) = sq.owned {
                self.changes
                    .push((FarKey::Section(square_at(level, *p)), None));
            }
        }
        self.squares.clear();
        self.held.clear();
        self.pending.clear();
        self.tainted.clear();
        self.meshing.clear();
        self.inline = None;
        self.generation = self.generation.wrapping_add(1);
        self.cell = None;
        self.center = None;
        self.mask_dirty = true;
    }

    /// The server says these sections changed or became complete (T1-59,
    /// `LodSectionsChanged`): the held copies go, the squares that use them
    /// ask for them again, and keep the mesh they have until the new one is
    /// made. A section that is asked for right now may come back older than
    /// the change: it is asked for again at once, and once more when it does.
    pub fn stale(&mut self, keys: &[SectionKey]) {
        for k in keys {
            if self.pending.contains_key(k) {
                self.tainted.insert(*k);
                // Asked before it was served or changed: the next update
                // asks again, not the next retry.
                self.ask.push(*k);
            }
            let Some(sq) = self.squares.get_mut(&k.square()) else {
                continue;
            };
            if sq.wanted != Some(k.level) {
                // Of a level the square does not draw now.
                self.held.remove(k);
                continue;
            }
            if self.held.remove(k).is_some() {
                sq.left += 1;
                sq.version = sq.version.wrapping_add(1);
                sq.blocked = false;
                // It may still be listed from before, as held.
                if !sq.missing.contains(k) {
                    sq.missing.push(*k);
                }
            }
        }
    }

    /// A section arrived from the server.
    pub fn receive(&mut self, section: Arc<LodSection>) {
        let key = section.key;
        if self.pending.remove(&key).is_none() {
            return;
        }
        let Some(sq) = self.squares.get_mut(&key.square()) else {
            return;
        };
        if sq.wanted != Some(key.level) {
            return;
        }
        sq.blocked = false;
        if self.tainted.remove(&key) {
            // Asked before the change reached us: not trusted.
            return;
        }
        if self.held.insert(key, section).is_none() {
            sq.left = sq.left.saturating_sub(1);
        }
        sq.version = sq.version.wrapping_add(1);
    }

    /// One update: recompute the rings when the player moved, drop the
    /// squares that left them, ask for missing sections (passed to
    /// `request`, nearest squares first), collect meshed squares and hand
    /// complete ones to `pool`'s background workers, or mesh them on this
    /// thread within the budget without a pool.
    pub fn update(
        &mut self,
        pos: [f64; 2],
        pool: Option<&JobPool>,
        mut request: impl FnMut(&[SectionKey]),
    ) {
        let square = |v: f64| (v as i32).div_euclid(SQUARE_BLOCKS);
        let center = (square(pos[0]), square(pos[1]));
        if self.center != Some(center) {
            self.center = Some(center);
            self.mask_dirty = true;
        }
        let cell = (
            (pos[0] as i32).div_euclid(CELL),
            (pos[1] as i32).div_euclid(CELL),
        );
        let off = self.height <= 0 || self.outer <= self.inner || self.inner <= 0.0;
        if self.cell != Some(cell) || (off && !self.needed.is_empty()) {
            self.cell = Some(cell);
            self.rings(pos);
        }
        if off {
            return;
        }
        let now = Instant::now();
        // Asks that waited long enough are asked again.
        self.ask.extend(
            self.pending
                .iter()
                .filter(|(_, at)| now.duration_since(**at) >= RETRY)
                .map(|(k, _)| *k),
        );
        for k in self.ask.drain(..) {
            self.pending.remove(&k);
            if let Some(sq) = self.squares.get_mut(&k.square()) {
                sq.blocked = false;
            }
        }
        self.collect();
        // What each square still needs, nearest first, while there is room.
        for key in &self.needed {
            let Some(sq) = self.squares.get_mut(&(key.x, key.z)) else {
                continue;
            };
            if sq.blocked || sq.left == 0 {
                continue;
            }
            let (mut waiting, mut i) = (0, 0);
            while i < sq.missing.len() {
                if self.pending.len() + self.ask.len() >= MAX_PENDING {
                    break;
                }
                let k = sq.missing[i];
                if self.held.contains_key(&k) {
                    sq.missing.swap_remove(i);
                    continue;
                }
                if !self.pending.contains_key(&k) {
                    self.ask.push(k);
                }
                waiting += 1;
                i += 1;
                if waiting >= MAX_PER_SQUARE {
                    sq.blocked = true;
                    break;
                }
            }
        }
        for chunk in self.ask.chunks(protocol::MAX_LOD_SECTION_REQUEST) {
            request(chunk);
        }
        let mut asked = std::mem::take(&mut self.ask);
        for k in asked.drain(..) {
            self.pending.insert(k, now);
        }
        self.ask = asked;
        // Complete squares that changed since their mesh was made.
        self.jobs.clear();
        for key in &self.needed {
            if self.meshing.len() + self.jobs.len() >= MAX_MESHING {
                break;
            }
            let pos = (key.x, key.z);
            let Some(sq) = self.squares.get(&pos) else {
                continue;
            };
            if sq.left > 0
                || sq.meshed == Some((key.level, sq.version))
                || self.meshing.contains_key(&pos)
            {
                continue;
            }
            let sections = key
                .sections(self.height)
                .map(|k| self.held.get(&k).cloned())
                .collect::<Option<Vec<_>>>();
            if let Some(sections) = sections {
                self.jobs.push(Some((*key, sq.version, sections)));
            }
        }
        for i in 0..self.jobs.len() {
            let Some((key, version, sections)) = self.jobs[i].take() else {
                continue;
            };
            match pool {
                Some(pool) => self.submit(pool, key, version, sections),
                None if self.inline.is_none() => {
                    self.inline = Some(InlineSquare {
                        key,
                        version,
                        sections,
                        next: 0,
                        out: Vec::new(),
                        buf: Vec::new(),
                        mesher: SectionMesh::new(),
                    });
                }
                None => {
                    // Next update, when this thread's square is done.
                    self.jobs[i] = Some((key, version, sections));
                    break;
                }
            }
        }
        if pool.is_none() {
            self.mesh_inline();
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

    /// The squares drawn from sections. The far pass hides the height
    /// tiles there (one owner per square).
    pub fn owned(&self) -> impl Iterator<Item = SquarePos> + '_ {
        self.squares
            .iter()
            .filter(|(_, sq)| sq.owned.is_some())
            .map(|(p, _)| *p)
    }

    /// Whether the far pass must write its mask of squares again since the
    /// last call: then `Some`, with the square the player is in (the
    /// mask's center; `None` before the first update).
    pub fn take_mask(&mut self) -> Option<Option<SquarePos>> {
        if !self.mask_dirty {
            return None;
        }
        self.mask_dirty = false;
        Some(self.center)
    }

    /// Squares drawn from sections, wanted, and section keys asked for.
    #[must_use]
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.squares
                .values()
                .filter(|sq| sq.owned.is_some())
                .count(),
            self.needed.len(),
            self.pending.len(),
        )
    }

    /// The rings around `pos`: which squares are wanted at what level. A
    /// square that left them loses its mesh and its sections; one whose
    /// level changed asks for the other level's sections (its mesh stays
    /// until the new one is made).
    fn rings(&mut self, pos: [f64; 2]) {
        ring_squares(pos[0], pos[1], self.inner, self.outer, &mut self.needed);
        self.seen.clear();
        for k in &self.needed {
            self.seen.insert((k.x, k.z));
        }
        self.gone.clear();
        for (p, sq) in self.squares.iter() {
            if !self.seen.contains(p) {
                self.gone.push((*p, sq.owned, sq.wanted));
            }
        }
        let any_gone = !self.gone.is_empty();
        for (p, owned, wanted) in self.gone.drain(..) {
            self.squares.remove(&p);
            self.meshing.remove(&p);
            if let Some(level) = owned {
                self.changes
                    .push((FarKey::Section(square_at(level, p)), None));
                self.mask_dirty = true;
            }
            for level in [owned, wanted].into_iter().flatten() {
                for k in square_at(level, p).sections(self.height) {
                    self.held.remove(&k);
                }
            }
        }
        if any_gone {
            self.pending
                .retain(|k, _| self.squares.contains_key(&k.square()));
            self.tainted.retain(|k| self.pending.contains_key(k));
        }
        for key in &self.needed {
            let sq = self.squares.entry((key.x, key.z)).or_default();
            if sq.wanted != Some(key.level) {
                sq.wanted = Some(key.level);
                sq.missing.clear();
                for k in key.sections(self.height) {
                    if !self.held.contains_key(&k) {
                        sq.missing.push(k);
                    }
                }
                sq.left = sq.missing.len();
                sq.blocked = false;
            }
        }
    }

    /// Hands a complete square to a background worker.
    fn submit(
        &mut self,
        pool: &JobPool,
        key: SquareKey,
        version: u32,
        sections: Vec<Arc<LodSection>>,
    ) {
        self.meshing.insert((key.x, key.z), (key.level, version));
        let (colors, opaque, height, bottom) = (
            Arc::clone(&self.colors),
            Arc::clone(&self.opaque),
            self.height,
            self.bottom,
        );
        let (tx, generation) = (self.meshed_tx.clone(), self.generation);
        pool.submit(Priority::Background, CancelToken::new(), move |_| {
            let is_opaque =
                |b: world::BlockStateId| opaque.get(usize::from(b.0)).copied().unwrap_or(false);
            let color = |b: u16| color_of(&colors, b);
            let style = SectionStyle {
                is_opaque: &is_opaque,
                color: &color,
                bottom,
            };
            let mut out = Vec::new();
            SectionMesh::new().mesh_square(key, &sections, height, style, &mut out);
            // The session may be gone: nothing to deliver to then.
            let _ = tx.send((generation, key, version, out));
        });
    }

    /// Collects the squares workers meshed: those still wanted at that
    /// level are shown, the others (the rings moved on) are dropped.
    fn collect(&mut self) {
        while let Ok((generation, key, version, vertices)) = self.meshed_rx.try_recv() {
            if generation != self.generation
                || self.meshing.get(&(key.x, key.z)) != Some(&(key.level, version))
            {
                continue;
            }
            self.meshing.remove(&(key.x, key.z));
            self.show(key, version, vertices);
        }
    }

    /// Shows a square's mesh, replacing the one it had at another level.
    fn show(&mut self, key: SquareKey, version: u32, vertices: Vec<LodVertex>) {
        let Some(sq) = self.squares.get_mut(&(key.x, key.z)) else {
            return;
        };
        if sq.wanted != Some(key.level) {
            return;
        }
        sq.meshed = Some((key.level, version));
        // The mask changes when a square is handed over, not when its mesh
        // is made again.
        let first = sq.owned.is_none();
        let old = sq.owned.replace(key.level).filter(|old| *old != key.level);
        self.meshed += 1;
        self.mask_dirty |= first;
        if let Some(old) = old {
            let old = square_at(old, (key.x, key.z));
            self.changes.push((FarKey::Section(old), None));
            // The other level's sections are not needed any more.
            for k in old.sections(self.height) {
                self.held.remove(&k);
            }
        }
        self.changes.push((FarKey::Section(key), Some(vertices)));
    }

    /// Meshes the square in hand on this thread within [`MESH_BUDGET`], one
    /// section at a time.
    fn mesh_inline(&mut self) {
        let start = Instant::now();
        while start.elapsed() < MESH_BUDGET {
            let (key, version, done) = match self.inline.as_mut() {
                Some(job) => {
                    let InlineSquare {
                        key,
                        version,
                        sections,
                        next,
                        out,
                        buf,
                        mesher,
                    } = job;
                    let n = key.columns();
                    let i = i32::try_from(*next).unwrap_or(i32::MAX);
                    let at = [i % n, i / (n * n), (i / n) % n];
                    let is_opaque = |b: world::BlockStateId| {
                        self.opaque.get(usize::from(b.0)).copied().unwrap_or(false)
                    };
                    let color = |b: u16| color_of(&self.colors, b);
                    let style = SectionStyle {
                        is_opaque: &is_opaque,
                        color: &color,
                        bottom: self.bottom,
                    };
                    mesher.mesh_in_square(*key, sections, self.height, at, style, buf);
                    out.extend_from_slice(buf);
                    *next += 1;
                    (*key, *version, *next == sections.len())
                }
                None => break,
            };
            if done {
                match self.inline.take() {
                    Some(job) => self.show(key, version, job.out),
                    None => break,
                }
            }
        }
    }
}

/// The square `(x, z)` at `level`.
fn square_at(level: u8, (x, z): SquarePos) -> SquareKey {
    SquareKey { level, x, z }
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::{BlockStateId, Section, WorldBounds};

    const STONE: BlockStateId = BlockStateId(1);

    /// A session with a world of four sections from y −64 (a level-1
    /// square is 8 × 8 columns of two sections: 128 keys; level 2: 16,
    /// level 3: 4) and stone as its only opaque block.
    fn view(inner_chunks: i32, far_chunks: u32) -> VoxelView {
        let mut v = VoxelView::new(inner_chunks);
        v.set_bounds(WorldBounds {
            min_section_y: -4,
            section_count: 4,
        });
        v.set_opaque(vec![false, true]);
        v.set_distance(far_chunks);
        v
    }

    fn section(key: SectionKey, solid: bool) -> Arc<LodSection> {
        Arc::new(LodSection {
            key,
            section: if solid {
                Section::uniform(STONE)
            } else {
                Section::new()
            },
            emitters: Vec::new(),
        })
    }

    fn first(level: u8, x: i32, z: i32) -> SectionKey {
        square_at(level, (x, z))
            .sections(4)
            .next()
            .expect("a section")
    }

    /// Asks once and answers every key asked (air, or stone for the keys
    /// in `solid`); what was asked.
    fn round(v: &mut VoxelView, pos: [f64; 2], solid: &[SectionKey]) -> Vec<SectionKey> {
        let mut asked = Vec::new();
        v.update(pos, None, |k| asked.extend_from_slice(k));
        for k in &asked {
            v.receive(section(*k, solid.contains(k)));
        }
        asked
    }

    /// The changes since the last call: what, how many vertices, mesh
    /// (`true`) or removal.
    fn drain(v: &mut VoxelView) -> Vec<(FarKey, usize, bool)> {
        let mut out = Vec::new();
        v.take_changes(|c| match c {
            LodChange::Mesh(k, vertices) => out.push((k, vertices.len(), true)),
            LodChange::Remove(k) => out.push((k, 0, false)),
        });
        out
    }

    /// Updates, answering every key asked with air, until nothing is asked
    /// and nothing is meshed on this thread any more; the changes.
    fn settle(v: &mut VoxelView, pos: [f64; 2]) -> Vec<(FarKey, usize, bool)> {
        let mut out = Vec::new();
        for _ in 0..400 {
            let asked = round(v, pos, &[]);
            let changes = drain(v);
            if changes.is_empty() && asked.is_empty() && v.inline.is_none() {
                break;
            }
            out.extend(changes);
        }
        out
    }

    /// Answers everything around `pos` until every square wanted is shown.
    fn all_shown(v: &mut VoxelView, pos: [f64; 2]) {
        settle(v, pos);
    }

    fn asked_now(v: &mut VoxelView, pos: [f64; 2]) -> Vec<SectionKey> {
        let mut asked = Vec::new();
        v.update(pos, None, |k| asked.extend_from_slice(k));
        asked
    }

    fn key(level: u8, x: i32, z: i32) -> FarKey {
        FarKey::Section(SquareKey { level, x, z })
    }

    #[test]
    fn a_square_is_shown_whole_once_every_section_arrived() {
        let mut v = view(12, 0);
        let pos = [128.0, 128.0];
        assert!(asked_now(&mut v, pos).is_empty(), "off by default");
        v.set_distance(64);
        // Out to 64 chunks: 81 squares, 9 at level 1, 16 at level 2 and
        // 56 at level 3. As many keys as fit in flight, the player's
        // square first, bottom first.
        let stone = first(1, 0, 0);
        let asked = asked_now(&mut v, pos);
        assert_eq!(v.counts().1, 81);
        assert_eq!(asked.len(), MAX_PENDING);
        assert!(
            asked[..128]
                .iter()
                .all(|k| k.square() == (0, 0) && k.level == 1)
        );
        assert_eq!((asked[0].y, asked[127].y), (0, 1), "bottom first");
        // All answered but one: everything else is asked for and answered
        // as it goes, and shown; the player's square is not (one section
        // short).
        let missing = asked[5];
        for k in &asked {
            if *k != missing {
                v.receive(section(*k, *k == stone));
            }
        }
        let shown = settle(&mut v, pos);
        assert!(shown.iter().all(|(_, _, mesh)| *mesh), "{shown:?}");
        assert!(
            !shown.iter().any(|(k, _, _)| *k == key(1, 0, 0)),
            "one section missing"
        );
        assert_eq!(shown.len(), 80, "{shown:?}");
        assert_eq!(v.counts(), (80, 81, 1));
        assert_eq!(
            v.take_mask(),
            Some(Some((0, 0))),
            "the mask is written once"
        );
        assert_eq!(v.take_mask(), None);
        // The last section comes: the square is shown, with its stone (a
        // lone cube: six quads).
        v.receive(section(missing, false));
        let changes = settle(&mut v, pos);
        assert_eq!(changes, vec![(key(1, 0, 0), 36, true)], "{changes:?}");
        assert_eq!(v.take_mask(), Some(Some((0, 0))));
        assert_eq!(v.take_mask(), None);
        // Everything is drawn from sections now.
        assert!(settle(&mut v, pos).is_empty());
        assert_eq!(v.counts(), (81, 81, 0));
        assert_eq!(
            v.held.len(),
            9 * 128 + 16 * 16 + 56 * 4,
            "the sections of the squares shown"
        );
    }

    #[test]
    fn a_changed_section_is_asked_again_and_the_old_mesh_stays() {
        let mut v = view(12, 32);
        let pos = [128.0, 128.0];
        // 25 squares: the 3 × 3 around the player at level 1, the rest at
        // level 2.
        all_shown(&mut v, pos);
        assert_eq!(v.counts(), (25, 25, 0));
        let changed = first(1, 0, 0);
        let elsewhere = first(1, 900, 900);
        v.stale(&[changed, elsewhere]);
        assert_eq!(
            asked_now(&mut v, pos),
            vec![changed],
            "only the held section that changed"
        );
        assert!(
            settle(&mut v, pos).is_empty(),
            "the old mesh stays while the new one comes"
        );
        assert_eq!(v.counts().0, 25);
        // Said to have changed once more while it is asked for: what comes
        // first may be older than that, and is asked for again.
        v.stale(&[changed]);
        v.receive(section(changed, true));
        assert!(!v.held.contains_key(&changed), "not trusted");
        assert_eq!(asked_now(&mut v, pos), vec![changed]);
        v.receive(section(changed, true));
        let changes = settle(&mut v, pos);
        assert!(changes.contains(&(key(1, 0, 0), 36, true)), "{changes:?}");
        assert_eq!(v.counts(), (25, 25, 0));
    }

    #[test]
    fn a_square_that_leaves_the_rings_loses_its_mesh_and_its_sections() {
        let mut v = view(12, 32);
        all_shown(&mut v, pos());
        let far = [100_000.0, 0.0];
        // One update: the rings move, nothing of the new place is answered.
        v.update(far, None, |_| {});
        let changes = drain(&mut v);
        assert_eq!(changes.len(), 25, "{changes:?}");
        assert!(
            changes.iter().all(|(_, n, mesh)| *n == 0 && !mesh),
            "only removals"
        );
        assert!(v.held.is_empty(), "nothing of the old squares is kept");
        let (owned, needed, pending) = v.counts();
        // The player at x 100,000, z 0 (on the border of two square rows):
        // 20 squares out to 32 chunks, 6 of them at level 1 and 14 at level 2.
        assert_eq!(
            (owned, needed),
            (0, 20),
            "the squares around the new place are wanted"
        );
        assert_eq!(
            pending,
            6 * 128 + 14 * 16,
            "every key of them is asked for at once"
        );
        assert_eq!(v.take_mask(), Some(Some((390, 0))));
    }

    fn pos() -> [f64; 2] {
        [128.0, 128.0]
    }

    #[test]
    fn a_square_that_changes_its_level_is_redrawn_without_a_hole() {
        // 5 chunks of full data: the player's square at level 1, the eight
        // around it at level 2.
        let mut v = view(5, 16);
        all_shown(&mut v, pos());
        assert_eq!(v.counts(), (9, 9, 0));
        assert_eq!(v.held.len(), 128 + 8 * 16);
        // Half a square towards +x: the square ahead now lies in level 1's
        // ring, the three behind in level 3's (their centers are 383
        // blocks away); the four diagonal neighbors stay at level 2.
        let moved = [255.0, 128.0];
        let asked = round(&mut v, moved, &[]);
        assert_eq!(
            asked.len(),
            128 + 3 * 4,
            "the other level's sections of four squares: {asked:?}"
        );
        let changes = settle(&mut v, moved);
        let switches = [
            (key(2, 1, 0), key(1, 1, 0)),
            (key(2, -1, -1), key(3, -1, -1)),
            (key(2, -1, 0), key(3, -1, 0)),
            (key(2, -1, 1), key(3, -1, 1)),
        ];
        assert_eq!(changes.len(), 2 * switches.len(), "{changes:?}");
        for (old, new) in switches {
            // The old mesh goes and the new one comes in the same changes.
            let (old_at, new_at) = (
                changes.iter().position(|c| *c == (old, 0, false)),
                changes.iter().position(|c| *c == (new, 0, true)),
            );
            let (Some(old_at), Some(new_at)) = (old_at, new_at) else {
                panic!("{old:?} then {new:?} in {changes:?}");
            };
            assert!(old_at + 1 == new_at, "removed, then shown at once");
        }
        assert_eq!(v.counts(), (9, 9, 0), "never without its sections");
        assert_eq!(
            v.held.len(),
            2 * 128 + 4 * 16 + 3 * 4,
            "only the levels drawn"
        );
    }

    /// T1-60: with a job pool, squares are meshed on workers and handed
    /// over like inline meshes; work from before a `clear` is dropped.
    #[test]
    fn workers_mesh_squares_and_a_clear_drops_old_work() {
        let pool = JobPool::new(2).expect("pool");
        let mut v = view(12, 16);
        let pos = [128.0, 128.0];
        // Out to 16 chunks: the 3 × 3 squares around the player, level 1.
        let stone = first(1, 0, 0);
        let mut asked = Vec::new();
        v.update(pos, Some(&pool), |k| asked.extend_from_slice(k));
        assert_eq!(asked.len(), MAX_PENDING, "eight of the nine squares");
        for k in &asked {
            v.receive(section(*k, *k == stone));
        }
        let start = Instant::now();
        let (mut got, mut shown, mut later) = (false, 0, Vec::new());
        while shown < 8 {
            assert!(start.elapsed() < Duration::from_secs(10), "meshed in time");
            // Room in flight again: the ninth square is asked for meanwhile.
            v.update(pos, Some(&pool), |k| later.extend_from_slice(k));
            v.take_changes(|c| {
                if let LodChange::Mesh(k, vertices) = c {
                    shown += 1;
                    got |= k == key(1, 0, 0) && !vertices.is_empty();
                }
            });
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(got, "the player's square, with its stone");
        assert!(v.meshing.is_empty());
        // The ninth square is handed to a worker, then a travel: its mesh
        // is not shown.
        assert_eq!(later.len(), 128, "the ninth square");
        for k in &later {
            v.receive(section(*k, false));
        }
        v.update(pos, Some(&pool), |_| {});
        assert_eq!(v.meshing.len(), 1, "on a worker");
        v.clear();
        let mut removed = 0;
        v.take_changes(|c| removed += usize::from(matches!(c, LodChange::Remove(_))));
        assert_eq!(removed, 8, "the eight shown before");
        std::thread::sleep(Duration::from_millis(200));
        v.update(pos, Some(&pool), |_| {});
        let mut shown = false;
        v.take_changes(|c| shown |= matches!(c, LodChange::Mesh(..)));
        assert!(!shown, "work from before the clear is dropped");
    }
}
