//! Chunk loading queue with priorities (T1-10).
//!
//! Columns around the viewer go through `generate → light → mesh` as jobs on
//! the T0-02 pool; the main thread only schedules, cancels and applies
//! results, within a time budget per tick (no frame spikes). Jobs never touch
//! the `WorldMap`: they get copies of what they read (the map is owned by the
//! main thread, AGENTS.md rule 3).
//!
//! Priority (`docs/process/roadmap.md`, stage 1 additions): distance to the
//! viewer, discounted ahead of the movement direction (more when moving
//! faster); mesh chunks also weigh the vertical distance (height).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_core::jobs::{CancelToken, JobPool, Priority};
use light::{SectionLight, WorldLight, light_column, props_from_registry};
use mesh::{ChunkVisibility, MeshChunkBuilder, MeshChunkQuads, SectionNeighborhood};
use world::coords::{BlockPos, MeshChunkPos, SectionPos};
use world::{
    BlockStateId, Column, ColumnPos, ColumnState, Registry, RenderLayer, Section, WorldMap,
};
use worldgen::{GenContext, Pipeline};

/// Work closer than this priority score (blocks) runs in the `Visible` pool
/// class; the rest in `Prefetch`.
const NEAR_BLOCKS: f64 = 48.0;

/// The viewer: position in blocks and velocity in blocks per second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewer {
    /// Position (x, y, z) in blocks.
    pub pos: [f64; 3],
    /// Velocity (x, y, z) in blocks per second.
    pub velocity: [f64; 3],
}

impl Viewer {
    /// The column the viewer stands in.
    #[must_use]
    pub fn column(&self) -> ColumnPos {
        ColumnPos {
            x: (self.pos[0] / 16.0).floor() as i32,
            z: (self.pos[2] / 16.0).floor() as i32,
        }
    }

    /// Horizontal movement bias in `0..=0.5`: how strongly targets ahead are
    /// preferred (0 when standing, 0.5 from 10 blocks/s).
    fn bias(&self) -> (f64, [f64; 2]) {
        let (vx, vz) = (self.velocity[0], self.velocity[2]);
        let speed = (vx * vx + vz * vz).sqrt();
        if speed < 1e-6 {
            return (0.0, [0.0, 0.0]);
        }
        ((speed / 20.0).min(0.5), [vx / speed, vz / speed])
    }

    /// Load priority of a column (lower = sooner).
    #[must_use]
    pub fn column_priority(&self, c: ColumnPos) -> f64 {
        let dx = f64::from(c.x) * 16.0 + 8.0 - self.pos[0];
        let dz = f64::from(c.z) * 16.0 + 8.0 - self.pos[2];
        self.score(dx, 0.0, dz)
    }

    /// Mesh priority of a 32³ mesh chunk (lower = sooner), including height.
    #[must_use]
    pub fn mesh_priority(&self, m: MeshChunkPos) -> f64 {
        let dx = f64::from(m.x) * 32.0 + 16.0 - self.pos[0];
        let dy = f64::from(m.y) * 32.0 + 16.0 - self.pos[1];
        let dz = f64::from(m.z) * 32.0 + 16.0 - self.pos[2];
        self.score(dx, dy, dz)
    }

    fn score(&self, dx: f64, dy: f64, dz: f64) -> f64 {
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        let horizontal = (dx * dx + dz * dz).sqrt();
        let (bias, dir) = self.bias();
        if horizontal < 1e-6 || bias == 0.0 {
            return dist;
        }
        let cos = (dx * dir[0] + dz * dir[1]) / horizontal;
        dist * (1.0 - bias * cos)
    }
}

/// Loading parameters.
#[derive(Clone, Copy, Debug)]
pub struct LoadConfig {
    /// Columns within this Chebyshev radius are loaded.
    pub radius: i32,
    /// Columns are unloaded (and their jobs cancelled) beyond `radius + margin`.
    pub unload_margin: i32,
    /// Main-thread time per tick for applying finished results, at 60 ticks
    /// a second; slower ticks get proportionally more, up to 4× (T1-32), so
    /// loading does not slow down with the frame rate.
    pub apply_budget: Duration,
    /// Main-thread time per tick in total, scaled like `apply_budget`; job
    /// submission (which copies the job inputs) stops when it is used up and
    /// continues next tick.
    pub tick_budget: Duration,
    /// Jobs in flight at most (bounds queued work and main-thread copying).
    pub max_in_flight: usize,
    /// Generate columns the source does not have. Off when playing on a
    /// server: columns come only from the network (T2-02).
    pub generate: bool,
}

impl Default for LoadConfig {
    fn default() -> Self {
        Self {
            radius: 12,
            unload_margin: 2,
            apply_budget: Duration::from_millis(1),
            tick_budget: Duration::from_millis(2),
            max_in_flight: 96,
            generate: true,
        }
    }
}

/// Counters for tests and profiling.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadStats {
    /// Jobs submitted.
    pub submitted: u64,
    /// Jobs cancelled because their target left the load area.
    pub cancelled: u64,
    /// Results applied.
    pub applied: u64,
    /// Longest main-thread apply batch.
    pub max_apply: Duration,
    /// Longest whole `tick` (scheduling, copying job inputs, applying).
    pub max_tick: Duration,
    /// Longest candidate scan and sort.
    pub max_scan: Duration,
    /// Longest single job submission (copying its inputs).
    pub max_submit: Duration,
    /// Longest unload/cancel step.
    pub max_unload: Duration,
}

/// Where the last [`Loader::tick_with_source`] spent its main-thread time
/// (T1-26: the frame spike attribution inside the loader). Overwritten on
/// every tick; plain counters, no allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoaderCost {
    /// Cancelling jobs and unloading columns, light and meshes outside the
    /// kept area.
    pub unload: Duration,
    /// Columns unloaded.
    pub unloaded: u32,
    /// Mesh chunks dropped.
    pub meshes_dropped: u32,
    /// Applying finished results (inserting columns, light, meshes).
    pub apply: Duration,
    /// Results applied.
    pub applied: u32,
    /// Collecting and sorting candidates.
    pub scan: Duration,
    /// Candidates considered.
    pub candidates: u32,
    /// Submitting jobs (copying their inputs) and taking columns from the
    /// source.
    pub submit: Duration,
    /// Light jobs submitted (each copies a 3×3 block of columns).
    pub light_jobs: u32,
    /// Mesh jobs submitted (each copies a 4×4×4 block of sections).
    pub mesh_jobs: u32,
    /// Columns taken from the source (network or saves).
    pub sourced: u32,
    /// The longest single submission or source call.
    pub longest_submit: Duration,
    /// The longest single submission per kind (T1-37): a column taken from
    /// the source, a generation job, a light job, a mesh job.
    pub longest_by_kind: [Duration; 4],
}

enum JobOutput {
    /// The job could not produce its result; the target may be retried.
    Failed(Target),
    Generated(Column),
    Lit(ColumnPos, Vec<(SectionPos, SectionLight)>),
    Meshed(MeshChunkPos, Box<MeshChunkQuads>, ChunkVisibility),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Target {
    Generate(ColumnPos),
    Light(ColumnPos),
    Mesh(MeshChunkPos),
}

/// Loads the world around a viewer.
pub struct Loader {
    config: LoadConfig,
    registry: Arc<Registry>,
    pipeline: Arc<Pipeline>,
    context: Arc<GenContext>,
    in_flight: HashMap<Target, CancelToken>,
    lit: HashSet<ColumnPos>,
    meshes: HashMap<MeshChunkPos, MeshChunkQuads>,
    visibility: HashMap<MeshChunkPos, ChunkVisibility>,
    /// Mesh chunks stored or dropped since the last `take_changed_meshes`,
    /// when tracking is on.
    changed_meshes: Option<HashSet<MeshChunkPos>>,
    /// Columns removed from the map since the last `take_unloaded`, when
    /// tracking is on (the save path writes edited ones).
    unloaded: Option<Vec<Column>>,
    finished: VecDeque<JobOutput>,
    stats: LoadStats,
    cost: LoaderCost,
    /// When the last tick started, and this tick's budget scale.
    last_tick: Option<Instant>,
    budget_scale: f64,
}

/// How much of the per-tick budgets a tick gets, from the time since the
/// last tick: 1 at 60 ticks a second or faster, proportionally more for
/// slower ticks, at most 4 (15 FPS; a longer pause gets no more).
#[must_use]
pub fn budget_scale(since_last: Option<Duration>) -> f64 {
    since_last.map_or(1.0, |dt| (dt.as_secs_f64() * 60.0).clamp(1.0, 4.0))
}

impl Loader {
    /// A loader generating with `pipeline` and `context`.
    #[must_use]
    pub fn new(
        config: LoadConfig,
        registry: Arc<Registry>,
        pipeline: Arc<Pipeline>,
        context: Arc<GenContext>,
    ) -> Self {
        Self {
            config,
            registry,
            pipeline,
            context,
            in_flight: HashMap::new(),
            lit: HashSet::new(),
            meshes: HashMap::new(),
            visibility: HashMap::new(),
            changed_meshes: None,
            unloaded: None,
            finished: VecDeque::new(),
            stats: LoadStats::default(),
            cost: LoaderCost::default(),
            last_tick: None,
            budget_scale: 1.0,
        }
    }

    /// Changes the load radius (T1-30): the next tick loads the new columns,
    /// Main-thread loading time per tick (T1-48, "Loading time per frame"):
    /// `total` for the whole tick, half of it for applying results. Kept
    /// within 0.5..=8 ms.
    pub fn set_tick_budget(&mut self, total: Duration) {
        let total = total.clamp(Duration::from_micros(500), Duration::from_millis(8));
        self.config.tick_budget = total;
        self.config.apply_budget = total / 2;
    }

    /// or cancels jobs and unloads columns past the new kept area.
    pub fn set_radius(&mut self, radius: i32) {
        self.config.radius = radius.max(1);
    }

    /// The load radius in columns.
    #[must_use]
    pub fn radius(&self) -> i32 {
        self.config.radius
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> LoadStats {
        self.stats
    }

    /// Where the last tick spent its main-thread time.
    #[must_use]
    pub fn last_cost(&self) -> LoaderCost {
        self.cost
    }

    /// Meshes ready for upload.
    #[must_use]
    pub fn meshes(&self) -> &HashMap<MeshChunkPos, MeshChunkQuads> {
        &self.meshes
    }

    /// Face-to-face visibility of meshed chunks for cave culling. Chunks
    /// without an entry (all air) are fully open.
    #[must_use]
    pub fn visibility(&self) -> &HashMap<MeshChunkPos, ChunkVisibility> {
        &self.visibility
    }

    /// Starts recording which mesh chunks change (for the renderer's batch
    /// re-copy); off by default so headless users keep no log.
    pub fn track_mesh_changes(&mut self) {
        self.changed_meshes.get_or_insert_with(HashSet::new);
    }

    /// Moves the mesh chunks stored or dropped since the last call into `out`.
    /// A chunk missing from [`Self::meshes`] was unloaded.
    pub fn take_changed_meshes(&mut self, out: &mut Vec<MeshChunkPos>) {
        if let Some(c) = &mut self.changed_meshes {
            out.extend(c.drain());
        }
    }

    /// Drops the whole world (a travel to another dimension, T4-02): every
    /// job is cancelled (late results are ignored), every column leaves the
    /// map and the light, every mesh is reported as removed, and finished
    /// results not applied yet are discarded.
    pub fn clear(&mut self, map: &mut WorldMap, light: &mut WorldLight) {
        for token in self.in_flight.values() {
            token.cancel();
        }
        self.in_flight.clear();
        self.finished.clear();
        self.lit.clear();
        let all: Vec<ColumnPos> = map.column_positions().collect();
        for c in all {
            if let Some(col) = map.remove_column(c)
                && let Some(out) = &mut self.unloaded
            {
                out.push(col);
            }
            light.remove_column_in(c, map.bounds());
        }
        if let Some(changed) = &mut self.changed_meshes {
            changed.extend(self.meshes.keys().copied());
        }
        self.meshes.clear();
        self.visibility.clear();
    }

    /// Starts keeping columns that leave the map (see [`Self::take_unloaded`]).
    pub fn track_unloads(&mut self) {
        self.unloaded.get_or_insert_with(Vec::new);
    }

    /// Moves the columns unloaded since the last call into `out`.
    pub fn take_unloaded(&mut self, out: &mut Vec<Column>) {
        if let Some(u) = &mut self.unloaded {
            out.append(u);
        }
    }

    /// Replaces a mesh chunk's quads and visibility (the edit path re-meshes
    /// on the main thread).
    pub fn store_mesh(&mut self, m: MeshChunkPos, quads: MeshChunkQuads, vis: ChunkVisibility) {
        self.meshes.insert(m, quads);
        if vis == ChunkVisibility::ALL {
            self.visibility.remove(&m);
        } else {
            self.visibility.insert(m, vis);
        }
        if let Some(c) = &mut self.changed_meshes {
            c.insert(m);
        }
    }

    /// Call after a block edit at `pos`: cancels jobs whose inputs (copied
    /// blocks) now are stale — meshing of the affected mesh chunks and
    /// lighting of the 3×3 columns around — and drops their finished but not
    /// yet applied results. Cancelled targets are scheduled again.
    pub fn block_changed(&mut self, pos: BlockPos) {
        let affected = mesh::affected_mesh_chunks(pos);
        let col = ColumnPos::of_block(pos);
        let stale = |t: &Target| match *t {
            Target::Mesh(m) => affected.as_slice().contains(&m),
            Target::Light(c) => (c.x - col.x).abs() <= 1 && (c.z - col.z).abs() <= 1,
            Target::Generate(_) => false,
        };
        let mut cancelled = 0;
        self.in_flight.retain(|t, token| {
            let keep = !stale(t);
            if !keep {
                token.cancel();
                cancelled += 1;
            }
            keep
        });
        self.stats.cancelled += cancelled;
        self.finished.retain(|out| match out {
            JobOutput::Meshed(m, ..) => !stale(&Target::Mesh(*m)),
            JobOutput::Lit(c, _) => !stale(&Target::Light(*c)),
            _ => true,
        });
    }

    /// Whether a mesh chunk has been meshed (and not unloaded).
    #[must_use]
    pub fn has_mesh(&self, m: MeshChunkPos) -> bool {
        self.meshes.contains_key(&m)
    }

    /// Whether a column has blocks, light and all its mesh chunks.
    #[must_use]
    pub fn is_ready(&self, map: &WorldMap, c: ColumnPos) -> bool {
        if !self.lit.contains(&c) {
            return false;
        }
        let b = map.bounds();
        let (y0, y1) = (
            b.min_section_y.div_euclid(2),
            (b.min_section_y + b.section_count as i32 - 1).div_euclid(2),
        );
        (y0..=y1).all(|my| {
            self.meshes.contains_key(&MeshChunkPos {
                x: c.x.div_euclid(2),
                y: my,
                z: c.z.div_euclid(2),
            })
        })
    }

    /// One main-thread step: unload and cancel what left the area, apply
    /// finished results within the budget, submit new jobs by priority.
    pub fn tick(
        &mut self,
        viewer: &Viewer,
        map: &mut WorldMap,
        light: &mut WorldLight,
        pool: &JobPool,
    ) {
        self.tick_with_source(viewer, map, light, pool, None);
    }

    /// [`Self::tick`] with a source of saved columns: a column the source
    /// returns is used instead of generating it (single-player saves). The
    /// source runs on the main thread within the tick budget.
    pub fn tick_with_source(
        &mut self,
        viewer: &Viewer,
        map: &mut WorldMap,
        light: &mut WorldLight,
        pool: &JobPool,
        mut source: Option<&mut dyn FnMut(ColumnPos) -> Option<Column>>,
    ) {
        let start = Instant::now();
        self.budget_scale = budget_scale(self.last_tick.map(|t| start - t));
        self.last_tick = Some(start);
        self.cost = LoaderCost::default();
        let center = viewer.column();
        // Columns within the radius become ready: their mesh chunks need light
        // one column further (2×2 cores) and blocks two columns further (4×4),
        // so the kept area is radius + 2 + margin.
        let keep = self.config.radius + 2 + self.config.unload_margin;
        let inside =
            |c: ColumnPos, lim: i32| (c.x - center.x).abs() <= lim && (c.z - center.z).abs() <= lim;

        // 1. Cancel jobs and unload columns outside the kept area.
        self.in_flight.retain(|t, token| {
            let c = match *t {
                Target::Generate(c) | Target::Light(c) => c,
                Target::Mesh(m) => ColumnPos {
                    x: m.x * 2,
                    z: m.z * 2,
                },
            };
            let keep_it = inside(c, keep + 1);
            if !keep_it {
                token.cancel();
                self.stats.cancelled += 1;
            }
            keep_it
        });
        let gone: Vec<ColumnPos> = self
            .lit
            .iter()
            .copied()
            .filter(|&c| !inside(c, keep))
            .collect();
        for c in gone {
            self.lit.remove(&c);
        }
        let loaded: Vec<ColumnPos> = map
            .column_positions()
            .filter(|&c| !inside(c, keep))
            .collect();
        self.cost.unloaded = loaded.len() as u32;
        for c in loaded {
            if let Some(col) = map.remove_column(c)
                && let Some(out) = &mut self.unloaded
            {
                out.push(col);
            }
            light.remove_column_in(c, map.bounds());
        }
        let changed = &mut self.changed_meshes;
        let dropped = &mut self.cost.meshes_dropped;
        self.meshes.retain(|m, _| {
            let keep_it = inside(
                ColumnPos {
                    x: m.x * 2,
                    z: m.z * 2,
                },
                keep + 1,
            );
            if !keep_it {
                *dropped += 1;
                if let Some(c) = changed.as_mut() {
                    c.insert(*m);
                }
            }
            keep_it
        });
        self.visibility.retain(|m, _| {
            inside(
                ColumnPos {
                    x: m.x * 2,
                    z: m.z * 2,
                },
                keep + 1,
            )
        });

        self.cost.unload = start.elapsed();
        self.stats.max_unload = self.stats.max_unload.max(self.cost.unload);
        // 2. Apply finished results within the budget.
        self.finished.extend(
            pool.drain_completed()
                .filter_map(|j| j.downcast::<JobOutput>()),
        );
        let apply_start = Instant::now();
        while let Some(out) = self.finished.pop_front() {
            self.apply(out, map, light, &inside, keep);
            self.stats.applied += 1;
            self.cost.applied += 1;
            if apply_start.elapsed() >= self.config.apply_budget.mul_f64(self.budget_scale) {
                break;
            }
        }
        self.cost.apply = apply_start.elapsed();
        self.stats.max_apply = self.stats.max_apply.max(self.cost.apply);
        self.schedule(viewer, map, pool, start, &mut source);
        self.stats.max_tick = self.stats.max_tick.max(start.elapsed());
    }

    fn apply(
        &mut self,
        out: JobOutput,
        map: &mut WorldMap,
        light: &mut WorldLight,
        inside: &impl Fn(ColumnPos, i32) -> bool,
        keep: i32,
    ) {
        {
            match out {
                JobOutput::Failed(t) => {
                    self.in_flight.remove(&t);
                }
                JobOutput::Generated(column) => {
                    let pos = column.pos();
                    self.in_flight.remove(&Target::Generate(pos));
                    if inside(pos, keep) {
                        let _ = map.insert_column(column);
                        if let Some(s) = map.column_state_mut(pos) {
                            *s = ColumnState::Generating;
                        }
                    }
                }
                JobOutput::Lit(pos, sections) => {
                    if self.in_flight.remove(&Target::Light(pos)).is_some()
                        && inside(pos, keep)
                        && map.column(pos).is_some()
                    {
                        for (sp, l) in sections {
                            light.insert(sp, l);
                        }
                        self.lit.insert(pos);
                        if let Some(s) = map.column_state_mut(pos) {
                            *s = ColumnState::Lit;
                        }
                    }
                }
                JobOutput::Meshed(m, quads, vis) => {
                    // A result whose job was cancelled (an edit made its
                    // input stale) is dropped.
                    if self.in_flight.remove(&Target::Mesh(m)).is_some()
                        && inside(
                            ColumnPos {
                                x: m.x * 2,
                                z: m.z * 2,
                            },
                            keep + 1,
                        )
                    {
                        self.store_mesh(m, *quads, vis);
                    }
                }
            }
        }
    }

    fn schedule(
        &mut self,
        viewer: &Viewer,
        map: &WorldMap,
        pool: &JobPool,
        tick_start: Instant,
        source: &mut Option<&mut dyn FnMut(ColumnPos) -> Option<Column>>,
    ) {
        // 3. Submit new work by priority.
        let center = viewer.column();
        let r = self.config.radius;
        let inside =
            |c: ColumnPos, lim: i32| (c.x - center.x).abs() <= lim && (c.z - center.z).abs() <= lim;
        let scan_start = Instant::now();
        let mut candidates: Vec<(f64, Target)> = Vec::new();
        for x in center.x - r - 2..=center.x + r + 2 {
            for z in center.z - r - 2..=center.z + r + 2 {
                let c = ColumnPos { x, z };
                let p = viewer.column_priority(c);
                if map.column(c).is_none() {
                    candidates.push((p, Target::Generate(c)));
                } else if inside(c, r + 1)
                    && !self.lit.contains(&c)
                    && neighbors(c).all(|n| map.column(n).is_some())
                {
                    candidates.push((p, Target::Light(c)));
                }
            }
        }
        let b = map.bounds();
        let (my0, my1) = (
            b.min_section_y.div_euclid(2),
            (b.min_section_y + b.section_count as i32 - 1).div_euclid(2),
        );
        for mx in (center.x - r).div_euclid(2)..=(center.x + r).div_euclid(2) {
            for mz in (center.z - r).div_euclid(2)..=(center.z + r).div_euclid(2) {
                // The 2×2 core columns must be lit and the 4×4 around generated.
                let core_lit = (0..2).all(|i| {
                    (0..2).all(|k| {
                        self.lit.contains(&ColumnPos {
                            x: mx * 2 + i,
                            z: mz * 2 + k,
                        })
                    })
                });
                if !core_lit {
                    continue;
                }
                let blocks = (-1..3).all(|i| {
                    (-1..3).all(|k| {
                        map.column(ColumnPos {
                            x: mx * 2 + i,
                            z: mz * 2 + k,
                        })
                        .is_some()
                    })
                });
                if !blocks {
                    continue;
                }
                for my in my0..=my1 {
                    let m = MeshChunkPos {
                        x: mx,
                        y: my,
                        z: mz,
                    };
                    if self.meshes.contains_key(&m) {
                        continue;
                    }
                    // All-air core: no geometry, no job (sky above the terrain).
                    let empty = (0..2).all(|i| {
                        (0..2).all(|k| {
                            (0..2).all(|j| {
                                map.column(ColumnPos {
                                    x: mx * 2 + i,
                                    z: mz * 2 + k,
                                })
                                .and_then(|c| c.section(my * 2 + j))
                                .is_none_or(Section::all_air)
                            })
                        })
                    });
                    if empty {
                        self.store_mesh(m, MeshChunkQuads::default(), ChunkVisibility::ALL);
                    } else {
                        candidates.push((viewer.mesh_priority(m), Target::Mesh(m)));
                    }
                }
            }
        }
        candidates.retain(|(_, t)| !self.in_flight.contains_key(t));
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.cost.scan = scan_start.elapsed();
        self.cost.candidates = candidates.len() as u32;
        self.stats.max_scan = self.stats.max_scan.max(self.cost.scan);
        let submit_start = Instant::now();
        for (score, target) in candidates {
            if self.in_flight.len() >= self.config.max_in_flight
                || tick_start.elapsed() >= self.config.tick_budget.mul_f64(self.budget_scale)
            {
                break;
            }
            let t = Instant::now();
            // Pool class by distance, not by job kind: near work of every kind
            // runs before far work of any kind (meshes must not wait for the
            // whole radius to generate).
            let class = if score < NEAR_BLOCKS {
                Priority::Visible
            } else {
                Priority::Prefetch
            };
            if let (Target::Generate(c), Some(src)) = (target, source.as_mut())
                && let Some(column) = src(c)
            {
                // Saved column: no job; applied like a generated one.
                self.in_flight.insert(target, CancelToken::new());
                self.finished.push_back(JobOutput::Generated(column));
                self.stats.submitted += 1;
                self.cost.sourced += 1;
                self.note_submit(t.elapsed(), 0);
                continue;
            }
            if matches!(target, Target::Generate(_)) && !self.config.generate {
                // Not arrived yet: asked again next tick.
                continue;
            }
            match target {
                Target::Light(_) => self.cost.light_jobs += 1,
                Target::Mesh(_) => self.cost.mesh_jobs += 1,
                Target::Generate(_) => {}
            }
            self.submit(target, map, pool, class);
            let kind = match target {
                Target::Generate(_) => 1,
                Target::Light(_) => 2,
                Target::Mesh(_) => 3,
            };
            self.note_submit(t.elapsed(), kind);
        }
        self.cost.submit = submit_start.elapsed();
    }

    fn note_submit(&mut self, d: Duration, kind: usize) {
        self.stats.max_submit = self.stats.max_submit.max(d);
        self.cost.longest_submit = self.cost.longest_submit.max(d);
        self.cost.longest_by_kind[kind] = self.cost.longest_by_kind[kind].max(d);
    }

    fn submit(&mut self, target: Target, map: &WorldMap, pool: &JobPool, class: Priority) {
        let token = CancelToken::new();
        let registry = Arc::clone(&self.registry);
        match target {
            Target::Generate(c) => {
                let (pipeline, ctx) = (Arc::clone(&self.pipeline), Arc::clone(&self.context));
                pool.submit(class, token.clone(), move |_| {
                    let column = pipeline.generate(&ctx, c).into_column(&registry);
                    column.map_or(JobOutput::Failed(target), JobOutput::Generated)
                });
            }
            Target::Light(c) => {
                // A private 3×3 map: light_column needs the neighbors' blocks
                // only. The main thread clones the columns (shared section
                // pointers, ≈ 10 µs); the worker builds the map, whose slot
                // table is a large allocation that cost 0.3–5.8 ms on the main
                // thread (T1-37).
                let columns: Vec<Column> = std::iter::once(c)
                    .chain(neighbors(c))
                    .filter_map(|n| map.column(n).cloned())
                    .collect();
                let bounds = map.bounds();
                pool.submit(class, token.clone(), move |_| {
                    let mut local = WorldMap::new(Arc::clone(&registry), bounds);
                    for col in columns {
                        let _ = local.insert_column(col);
                    }
                    let props = props_from_registry(&registry);
                    let mut lights = WorldLight::new();
                    if light_column(&local, &mut lights, c, &props).is_err() {
                        return JobOutput::Failed(target);
                    }
                    let b = local.bounds();
                    let sections = (0..b.section_count as i32)
                        .filter_map(|i| {
                            let sp = SectionPos {
                                x: c.x,
                                y: b.min_section_y + i,
                                z: c.z,
                            };
                            lights.get(sp).map(|l| (sp, l.clone()))
                        })
                        .collect();
                    JobOutput::Lit(c, sections)
                });
            }
            Target::Mesh(m) => {
                let neighborhood = SectionNeighborhood::from_fn(m, |sp| {
                    map.column(ColumnPos { x: sp.x, z: sp.z })
                        .and_then(|col| col.section(sp.y))
                        .cloned()
                        .unwrap_or_else(Section::new)
                });
                pool.submit(class, token.clone(), move |_| {
                    let mut builder = MeshChunkBuilder::new();
                    let mut quads = builder.build(&neighborhood, |b| registry.props(b).transparent);
                    // Water and other blended blocks go to the translucent
                    // pass (T1-41).
                    quads.split_translucent(|b| {
                        registry.props(b).render_layer == RenderLayer::Translucent
                    });
                    let vis = ChunkVisibility::from_voxels(builder.voxels(), |v| {
                        registry.props(BlockStateId(v)).opaque
                    });
                    JobOutput::Meshed(m, Box::new(quads), vis)
                });
            }
        }
        self.in_flight.insert(target, token);
        self.stats.submitted += 1;
    }
}

fn neighbors(c: ColumnPos) -> impl Iterator<Item = ColumnPos> {
    (-1..=1)
        .flat_map(move |dx| {
            (-1..=1).map(move |dz| ColumnPos {
                x: c.x + dx,
                z: c.z + dz,
            })
        })
        .filter(move |&n| n != c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slower_frames_get_proportionally_more_budget() {
        let ms = |m: u64| Some(Duration::from_millis(m));
        assert_eq!(budget_scale(None), 1.0);
        assert_eq!(budget_scale(ms(7)), 1.0, "fast frames keep the base");
        assert!((budget_scale(ms(33)) - 1.98).abs() < 1e-9, "30 FPS: twice");
        assert_eq!(budget_scale(ms(500)), 4.0, "a pause gets no more than 4x");
    }

    #[test]
    fn nearer_first_and_ahead_before_behind() {
        let still = Viewer {
            pos: [8.0, 64.0, 8.0],
            velocity: [0.0; 3],
        };
        assert!(
            still.column_priority(ColumnPos { x: 1, z: 0 })
                < still.column_priority(ColumnPos { x: 3, z: 0 })
        );
        assert_eq!(
            still.column_priority(ColumnPos { x: 2, z: 0 }),
            still.column_priority(ColumnPos { x: -2, z: 0 }),
            "no direction when standing"
        );
        let running = Viewer {
            velocity: [8.0, 0.0, 0.0],
            ..still
        };
        let ahead = running.column_priority(ColumnPos { x: 2, z: 0 });
        let behind = running.column_priority(ColumnPos { x: -2, z: 0 });
        assert!(ahead < behind);
        let flying = Viewer {
            velocity: [40.0, 0.0, 0.0],
            ..still
        };
        assert!(
            flying.column_priority(ColumnPos { x: 4, z: 0 })
                < running.column_priority(ColumnPos { x: 4, z: 0 }),
            "faster movement prefers the front more"
        );
        // Height: the mesh chunk at the viewer's level beats one far above.
        assert!(
            still.mesh_priority(MeshChunkPos { x: 0, y: 2, z: 0 })
                < still.mesh_priority(MeshChunkPos { x: 0, y: 6, z: 0 })
        );
    }
}
