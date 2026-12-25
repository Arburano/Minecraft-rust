//! The region's grid physics (ADR-0019 §2, §4, §8; `moving-structures.md`
//! "Physics step"): one Rapier world per region, stepped at 20 Hz inside the
//! region tick.
//!
//! - Grid bodies take their mass properties from [`MassAccum`] (colliders
//!   have density 0); each grid section is one compound collider of merged
//!   boxes, rebuilt only when that section changes.
//! - The terrain is not loaded into Rapier: the sections a grid's swept
//!   bounds touch become static colliders, cached by section version and
//!   dropped when no grid is near.
//! - Forces: the dimension's gravity (Rapier's) plus its point sources
//!   (T4-07, a force at the center of mass), quadratic drag scaled by air
//!   pressure, buoyancy in fluid blocks, `lift` blocks, and the native force
//!   API ([`GridWorld::apply_force`], batched per tick; the WIT API is T4-04).
//! - Rapier's sleeping puts grids at rest to sleep. Over the physics time
//!   budget the active grid farthest from any player is frozen (a fixed body,
//!   still walkable) each tick; frozen grids wake nearest-first when the step
//!   takes under half the budget.
//!
//! Rapier works in `f32` relative to the region origin; poses are kept in
//! `f64` world space on the [`Grid`].

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use glam::{DVec3, IVec3, Quat, Vec3};
use rapier3d::glamx::glam as rg;
use rapier3d::prelude::{
    ColliderBuilder, ColliderHandle, MassProperties, PhysicsWorld, Pose, RigidBodyBuilder,
    RigidBodyHandle, RigidBodyType, SharedShape,
};
use world::coords::{BlockPos, SectionPos};
use world::dimension::DimensionPhysics;
use world::{BlockStateId, Registry, Section};

use super::boxes::{CellBox, SolidMask, merge_boxes, solid_mask};
use super::{Grid, GridError, GridId, GridLimits, GridPose, GridVelocity};

/// Region tick length, seconds (20 TPS).
pub const TICK_DT: f32 = 0.05;
/// Solver substeps per tick (`moving-structures.md`: 3).
pub const SUBSTEPS: usize = 3;
/// Speed above which continuous collision detection is on, m/s.
const CCD_SPEED: f32 = 20.0;
/// Ticks a cached terrain collider survives without a grid nearby.
const TERRAIN_TTL: u64 = 40;

/// Read access to the region's terrain sections. `version` changes whenever
/// the section's blocks change (the collider cache key).
pub trait TerrainSource {
    /// The section at `pos` and its version; `None` when not loaded (treated
    /// as empty).
    fn section(&self, pos: SectionPos) -> Option<(&Section, u64)>;

    /// Whether the column `(x, z)` (in columns) is loaded. A grid whose swept
    /// bounds touch a column that is not loaded waits, held in place, so it
    /// never falls through terrain that has not arrived yet.
    fn column_loaded(&self, x: i32, z: i32) -> bool {
        let _ = (x, z);
        true
    }
}

/// The region's live columns: sections and their versions from the map.
impl TerrainSource for world::WorldMap {
    fn section(&self, pos: SectionPos) -> Option<(&Section, u64)> {
        Some((
            world::WorldMap::section(self, pos)?,
            self.section_version(pos)?,
        ))
    }

    fn column_loaded(&self, x: i32, z: i32) -> bool {
        self.column(world::ColumnPos { x, z }).is_some()
    }
}

/// A terrain made of a map of sections (tests, benchmarks, tools).
#[derive(Default)]
pub struct MapTerrain {
    /// Sections and their versions.
    pub sections: HashMap<SectionPos, (Section, u64)>,
}

impl MapTerrain {
    /// Sets a block, bumping the section version.
    pub fn set(&mut self, pos: BlockPos, state: BlockStateId) {
        let e = self
            .sections
            .entry(pos.section())
            .or_insert_with(|| (Section::new(), 0));
        e.0.set(pos.index_in_section(), state);
        e.1 += 1;
    }
}

impl TerrainSource for MapTerrain {
    fn section(&self, pos: SectionPos) -> Option<(&Section, u64)> {
        self.sections.get(&pos).map(|(s, v)| (s, *v))
    }
}

/// How a grid is simulated now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridState {
    /// Moving, simulated every tick.
    Active,
    /// At rest; Rapier skips it until something touches or pushes it.
    Sleeping,
    /// Frozen over the physics budget: fixed in place, still collidable.
    Frozen,
    /// Held in place until the terrain its swept bounds touch is loaded.
    Waiting,
}

/// Closing speed below which a contact never breaks anything (resting and
/// sliding), m/s.
const MIN_IMPACT_SPEED: f32 = 2.0;

/// A fragile grid block hit harder than its `break_energy` (T4-04).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridImpact {
    /// The grid.
    pub grid: GridId,
    /// The block, in grid coordinates.
    pub block: BlockPos,
    /// Impact energy: ½ × grid mass × closing speed², shared between the
    /// contact points of the hit.
    pub energy: f32,
}

/// What one step did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepReport {
    /// Wall time of the whole step, ms.
    pub physics_ms: f64,
    /// Grid colliders rebuilt after edits.
    pub section_rebuilds: u32,
    /// Terrain colliders built (cache misses).
    pub terrain_built: u32,
    /// Terrain colliders dropped (no grid near).
    pub terrain_dropped: u32,
    /// Grids frozen this tick.
    pub frozen: u32,
    /// Grids woken from frozen this tick.
    pub unfrozen: u32,
}

/// Settings of a region's grid world.
#[derive(Clone, Debug)]
pub struct GridWorldConfig {
    /// The region's dimension physics (gravity, pressure, drag, fluid density).
    pub dimension: DimensionPhysics,
    /// Per-region limits.
    pub limits: GridLimits,
    /// World point Rapier's origin sits at (the region's center keeps `f32`
    /// precise).
    pub origin: DVec3,
}

struct GridEntry {
    grid: Grid,
    body: RigidBodyHandle,
    colliders: BTreeMap<SectionPos, ColliderHandle>,
    frozen: Option<(Vec3, Vec3)>,
    /// Held (frozen) until its terrain is loaded.
    waiting: bool,
    /// Linear and angular velocity going into the current step.
    before: (Vec3, Vec3),
}

struct TerrainEntry {
    version: u64,
    collider: Option<ColliderHandle>,
    fluid: bool,
    last_used: u64,
}

/// Builds section colliders: per-state lookup tables and reused buffers.
struct ColliderMaker {
    solid: Vec<bool>,
    friction: Vec<f32>,
    restitution: Vec<f32>,
    boxes: Vec<CellBox>,
    mask: SolidMask,
}

/// One region's grids and their Rapier world.
pub struct GridWorld {
    world: PhysicsWorld,
    config: GridWorldConfig,
    maker: ColliderMaker,
    fluid: Vec<bool>,
    volume: Vec<f32>,
    /// `break_energy` of fragile states, infinite for the rest.
    breaks: Vec<f32>,
    any_fragile: bool,
    impacts: Vec<GridImpact>,
    grids: BTreeMap<GridId, GridEntry>,
    terrain: HashMap<SectionPos, TerrainEntry>,
    forces: Vec<(GridId, Vec3, Vec3, Vec3)>,
    tick: u64,
    // Reused buffers (no allocations per tick at steady state).
    dirty: Vec<SectionPos>,
    order: Vec<(u64, GridId)>,
}

fn rv(v: Vec3) -> rg::Vec3 {
    rg::Vec3::new(v.x, v.y, v.z)
}

fn gv(v: rg::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn rq(q: Quat) -> rg::Quat {
    rg::Quat::from_xyzw(q.x, q.y, q.z, q.w)
}

fn gq(q: rg::Quat) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}

impl GridWorld {
    /// An empty grid world for one region.
    #[must_use]
    pub fn new(config: GridWorldConfig, registry: &Registry) -> Self {
        let mut world = PhysicsWorld::new();
        let g = config.dimension.gravity;
        world.gravity = rg::Vec3::new(g[0] as f32, g[1] as f32, g[2] as f32);
        world.integration_parameters.dt = TICK_DT;
        world.integration_parameters.num_solver_iterations = SUBSTEPS;
        let n = registry.len();
        let ids = || (0..n).map(|i| registry.physics(BlockStateId(i as u16)));
        Self {
            world,
            config,
            maker: ColliderMaker {
                solid: ids().map(|p| p.is_solid()).collect(),
                friction: ids().map(|p| p.friction).collect(),
                restitution: ids().map(|p| p.restitution).collect(),
                boxes: Vec::with_capacity(256),
                mask: [0; 256],
            },
            fluid: ids().map(|p| p.fluid).collect(),
            volume: ids().map(|p| p.volume).collect(),
            breaks: ids()
                .map(|p| {
                    if p.fragile {
                        p.break_energy
                    } else {
                        f32::INFINITY
                    }
                })
                .collect(),
            any_fragile: ids().any(|p| p.fragile),
            impacts: Vec::new(),
            grids: BTreeMap::new(),
            terrain: HashMap::new(),
            forces: Vec::with_capacity(64),
            tick: 0,
            dirty: Vec::with_capacity(64),
            order: Vec::with_capacity(64),
        }
    }

    /// The limits in force.
    #[must_use]
    pub fn limits(&self) -> GridLimits {
        self.config.limits
    }

    /// Replaces the limits (a datapack reload); existing grids stay.
    pub fn set_limits(&mut self, limits: GridLimits) {
        self.config.limits = limits;
    }

    /// Number of grids.
    #[must_use]
    pub fn len(&self) -> usize {
        self.grids.len()
    }

    /// Whether the region has no grids.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.grids.is_empty()
    }

    /// Grid ids in order.
    pub fn ids(&self) -> impl Iterator<Item = GridId> + '_ {
        self.grids.keys().copied()
    }

    /// A grid.
    #[must_use]
    pub fn grid(&self, id: GridId) -> Option<&Grid> {
        self.grids.get(&id).map(|e| &e.grid)
    }

    /// A grid for editing its blocks (through [`Grid::set_block`]); changed
    /// sections get new colliders and mass at the next step.
    pub fn grid_mut(&mut self, id: GridId) -> Option<&mut Grid> {
        self.grids.get_mut(&id).map(|e| &mut e.grid)
    }

    /// Number of cached terrain sections.
    #[must_use]
    pub fn terrain_cached(&self) -> usize {
        self.terrain.len()
    }

    /// Adds a grid (assembled, loaded or handed over from another region) at
    /// its stored pose and velocity. Refused over `max_grids` or
    /// `max_blocks_per_grid`.
    pub fn insert(&mut self, mut grid: Grid) -> Result<(), GridError> {
        self.can_insert(&grid)?;
        let limits = self.config.limits;
        grid.set_max_blocks(limits.max_blocks_per_grid);
        let id = grid.id();
        let body = RigidBodyBuilder::dynamic()
            .pose(self.to_rapier_pose(&grid.pose))
            .linvel(rv(grid.velocity.linear))
            .angvel(rv(grid.velocity.angular))
            .build();
        let body = self.world.bodies.insert(body);
        // Every section is new to Rapier.
        let mut all: Vec<SectionPos> = grid.sections().map(|(p, _)| p).collect();
        let mut stale = Vec::new();
        grid.take_dirty(&mut stale);
        all.extend(stale);
        all.sort_unstable();
        all.dedup();
        let mut entry = GridEntry {
            grid,
            body,
            colliders: BTreeMap::new(),
            frozen: None,
            waiting: false,
            before: (Vec3::ZERO, Vec3::ZERO),
        };
        for pos in all {
            rebuild_section(&mut self.world, &mut self.maker, &mut entry, pos);
        }
        update_mass(&mut self.world, &entry);
        self.grids.insert(id, entry);
        Ok(())
    }

    /// Whether [`Self::insert`] would accept `grid` (it consumes the grid,
    /// so a caller that must keep a refused grid checks first).
    pub fn can_insert(&self, grid: &Grid) -> Result<(), GridError> {
        let limits = self.config.limits;
        if self.grids.len() >= limits.max_grids {
            return Err(GridError::TooManyGrids(limits.max_grids));
        }
        if grid.block_count() > limits.max_blocks_per_grid {
            return Err(GridError::TooManyBlocks(limits.max_blocks_per_grid));
        }
        Ok(())
    }

    /// Removes a grid (disassembly, unload, or handoff to another region),
    /// with its pose and velocity up to date.
    pub fn remove(&mut self, id: GridId) -> Option<Grid> {
        let mut entry = self.grids.remove(&id)?;
        self.write_back(&mut entry);
        let w = &mut self.world;
        w.bodies.remove(
            entry.body,
            &mut w.islands,
            &mut w.colliders,
            &mut w.impulse_joints,
            &mut w.multibody_joints,
            &mut w.soft_bodies,
            true,
        );
        Some(entry.grid)
    }

    /// Queues a force at a local point of a grid for the next step (the
    /// native force API; mods get it through the `grids` WIT API in T4-04).
    pub fn apply_force(&mut self, id: GridId, local_point: Vec3, force: Vec3) {
        self.forces.push((id, local_point, force, Vec3::ZERO));
    }

    /// Queues a torque (world axes) for the next step.
    pub fn apply_torque(&mut self, id: GridId, torque: Vec3) {
        self.forces.push((id, Vec3::ZERO, Vec3::ZERO, torque));
    }

    /// The simulation state of a grid.
    #[must_use]
    pub fn state(&self, id: GridId) -> Option<GridState> {
        let e = self.grids.get(&id)?;
        if e.waiting {
            return Some(GridState::Waiting);
        }
        if e.frozen.is_some() {
            return Some(GridState::Frozen);
        }
        let body = self.world.bodies.get(e.body)?;
        Some(if body.is_sleeping() {
            GridState::Sleeping
        } else {
            GridState::Active
        })
    }

    /// World AABB of a grid swept over one tick at its current velocity,
    /// plus `margin` blocks; the region partition counts it as occupied
    /// (ADR-0019 "Crossing region borders").
    #[must_use]
    pub fn swept_bounds(&self, id: GridId, margin: f64) -> Option<(DVec3, DVec3)> {
        let e = self.grids.get(&id)?;
        Some(swept_aabb(&e.grid, margin))
    }

    /// The world center of mass of a grid: the region holding it owns the grid.
    #[must_use]
    pub fn center_of_mass(&self, id: GridId) -> Option<DVec3> {
        let e = self.grids.get(&id)?;
        let center = e.grid.mass().props().map_or(DVec3::ZERO, |p| p.center);
        Some(e.grid.pose.to_world(center))
    }

    /// Rebuilds the colliders of sections edited since the last call and
    /// updates the bodies' mass. Returns the number of sections rebuilt.
    /// [`Self::step`] calls it first.
    pub fn sync_edits(&mut self) -> u32 {
        let mut rebuilt = 0;
        for entry in self.grids.values_mut() {
            entry.grid.take_dirty(&mut self.dirty);
            if !self.dirty.is_empty() {
                for &pos in &self.dirty {
                    rebuild_section(&mut self.world, &mut self.maker, entry, pos);
                    rebuilt += 1;
                }
                update_mass(&mut self.world, entry);
            }
        }
        rebuilt
    }

    /// One 20 Hz step: edits → colliders and mass, terrain near grids,
    /// forces, Rapier, write-back, budget. `players` are the world positions
    /// of players (frozen grids are chosen farthest from them).
    pub fn step(&mut self, terrain: &dyn TerrainSource, players: &[DVec3]) -> StepReport {
        let start = Instant::now();
        let mut report = StepReport::default();
        self.tick += 1;

        // 1. Edited sections.
        report.section_rebuilds = self.sync_edits();

        // 2. Grids wait while terrain they may touch is not loaded.
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        for (id, e) in &self.grids {
            let (lo, hi) = swept_aabb(&e.grid, 1.0);
            let (a, b) = section_range(lo, hi);
            let loaded = (a.z..=b.z).all(|z| (a.x..=b.x).all(|x| terrain.column_loaded(x, z)));
            if loaded == e.waiting {
                order.push((u64::from(loaded), *id));
            }
        }
        for &(loaded, id) in &order {
            if loaded == 1 {
                if let Some(e) = self.grids.get_mut(&id) {
                    e.waiting = false;
                }
                self.unfreeze(id);
            } else {
                if self.grids.get(&id).is_some_and(|e| e.frozen.is_none()) {
                    self.freeze(id);
                }
                if let Some(e) = self.grids.get_mut(&id) {
                    e.waiting = true;
                }
            }
        }

        // 3. Terrain near awake grids.
        let tick = self.tick;
        order.clear();
        order.extend(self.grids.keys().map(|id| (0, *id)));
        for &(_, id) in &order {
            let Some(entry) = self.grids.get(&id) else {
                continue;
            };
            let sleeping = self
                .world
                .bodies
                .get(entry.body)
                .is_none_or(|b| b.is_sleeping());
            if sleeping && entry.frozen.is_none() {
                // Keep its contact terrain alive without rebuilding.
                let (lo, hi) = swept_aabb(&entry.grid, 1.0);
                touch_sections(lo, hi, |p| {
                    if let Some(t) = self.terrain.get_mut(&p) {
                        t.last_used = tick;
                    }
                });
                continue;
            }
            let (lo, hi) = swept_aabb(&entry.grid, 1.0);
            let (lo_s, hi_s) = section_range(lo, hi);
            for y in lo_s.y..=hi_s.y {
                for z in lo_s.z..=hi_s.z {
                    for x in lo_s.x..=hi_s.x {
                        let p = SectionPos { x, y, z };
                        if self.ensure_terrain(terrain, p) {
                            report.terrain_built += 1;
                        }
                    }
                }
            }
        }
        // Drop terrain colliders no grid came near.
        let before = self.terrain.len();
        let w = &mut self.world;
        self.terrain.retain(|_, t| {
            let keep = tick.saturating_sub(t.last_used) <= TERRAIN_TTL;
            if !keep && let Some(h) = t.collider {
                w.colliders
                    .remove(h, &mut w.islands, &mut w.bodies, &mut w.soft_bodies, true);
            }
            keep
        });
        report.terrain_dropped = (before - self.terrain.len()) as u32;

        // 4. Forces.
        self.apply_forces(terrain);

        // 5. Rapier. Fragile blocks compare the velocities going in with
        // the contacts that come out.
        if self.any_fragile {
            for e in self.grids.values_mut() {
                if let Some(b) = self.world.bodies.get(e.body) {
                    e.before = (gv(b.linvel()), gv(b.angvel()));
                }
            }
        }
        self.world.step();
        if self.any_fragile {
            self.find_impacts();
        }

        // 6. Write back.
        for entry in self.grids.values_mut() {
            let Some(body) = self.world.bodies.get_mut(entry.body) else {
                continue;
            };
            body.enable_ccd(body.linvel().length() > CCD_SPEED);
        }
        let origin = self.config.origin;
        for entry in self.grids.values_mut() {
            write_back_with(&self.world, origin, entry);
        }

        // 7. Budget.
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let budget = self.config.limits.physics_ms_per_tick;
        order.clear();
        if ms > budget {
            // Freeze the awake grid farthest from players.
            for (id, e) in &self.grids {
                if e.frozen.is_none()
                    && self
                        .world
                        .bodies
                        .get(e.body)
                        .is_some_and(|b| !b.is_sleeping())
                {
                    order.push((distance_key(&e.grid, players), *id));
                }
            }
            if let Some(&(_, id)) = order.iter().max() {
                self.freeze(id);
                report.frozen += 1;
            }
        } else if ms < budget * 0.5 {
            for (id, e) in &self.grids {
                if e.frozen.is_some() && !e.waiting {
                    order.push((distance_key(&e.grid, players), *id));
                }
            }
            if let Some(&(_, id)) = order.iter().min() {
                self.unfreeze(id);
                report.unfrozen += 1;
            }
        }
        self.order = order;
        report.physics_ms = start.elapsed().as_secs_f64() * 1000.0;
        report
    }

    /// The fragile blocks broken by hits since the last call.
    pub fn take_impacts(&mut self, out: &mut Vec<GridImpact>) {
        out.append(&mut self.impacts);
    }

    /// The grid a collider belongs to (`None`: terrain).
    fn grid_of(&self, h: ColliderHandle) -> Option<GridId> {
        let tag = self.world.colliders.get(h)?.user_data;
        u64::try_from(tag.checked_sub(1)?).ok().map(GridId)
    }

    /// Velocity of the point `at` (world) of a grid going into this step,
    /// and its mass; terrain does not move.
    fn motion(&self, id: Option<GridId>, at: DVec3) -> (Vec3, f32) {
        let Some(e) = id.and_then(|id| self.grids.get(&id)) else {
            return (Vec3::ZERO, f32::INFINITY);
        };
        let Some(props) = e.grid.mass().props() else {
            return (Vec3::ZERO, f32::INFINITY);
        };
        let arm = (at - e.grid.pose.to_world(props.center)).as_vec3();
        (e.before.0 + e.before.1.cross(arm), props.mass as f32)
    }

    /// Fills `impacts` from the contacts the last step solved. Runs before
    /// the write-back: poses are still those going into the step.
    fn find_impacts(&mut self) {
        let mut found: Vec<GridImpact> = Vec::new();
        for pair in self.world.narrow_phase.contact_pairs() {
            let sides = [pair.collider1, pair.collider2];
            let ids = sides.map(|h| self.grid_of(h));
            if ids == [None, None] {
                continue;
            }
            let points: usize = pair
                .manifolds()
                .iter()
                .map(|m| m.points.iter().filter(|p| p.data.impulse > 0.0).count())
                .sum();
            if points == 0 {
                continue;
            }
            for m in pair.manifolds() {
                let normal = gv(m.data.normal);
                for point in m.points.iter().filter(|p| p.data.impulse > 0.0) {
                    for side in 0..2 {
                        let Some(id) = ids[side] else { continue };
                        let Some(e) = self.grids.get(&id) else {
                            continue;
                        };
                        let Some(collider) = self.world.colliders.get(sides[side]) else {
                            continue;
                        };
                        // The point and outward normal in the grid frame
                        // (the body frame).
                        let (local_p, local_n, sub) = if side == 0 {
                            (point.local_p1, m.local_n1, m.subshape_pos1())
                        } else {
                            (point.local_p2, m.local_n2, m.subshape_pos2())
                        };
                        let (mut p, mut n) = match sub {
                            Some(s) => (*s * local_p, s.rotation * local_n),
                            None => (local_p, local_n),
                        };
                        if let Some(w) = collider.position_wrt_parent() {
                            p = *w * p;
                            n = w.rotation * n;
                        }
                        // Just inside the surface lies the block that was hit.
                        let inside = gv(p) - gv(n) * 0.05;
                        let block = BlockPos::new(
                            inside.x.floor() as i32,
                            inside.y.floor() as i32,
                            inside.z.floor() as i32,
                        );
                        let state = e.grid.block(block);
                        let limit = self
                            .breaks
                            .get(usize::from(state.0))
                            .copied()
                            .unwrap_or(f32::INFINITY);
                        if state == BlockStateId::AIR || limit.is_infinite() {
                            continue;
                        }
                        let at = e.grid.pose.to_world(gv(p).as_dvec3());
                        let (v1, m1) = self.motion(ids[0], at);
                        let (v2, m2) = self.motion(ids[1], at);
                        // The normal points from the first to the second.
                        let speed = (v1 - v2).dot(normal);
                        if speed < MIN_IMPACT_SPEED {
                            continue;
                        }
                        // Reduced mass; terrain weighs infinitely much.
                        let mass = 1.0 / (1.0 / m1 + 1.0 / m2);
                        let energy = 0.5 * mass * speed * speed / points as f32;
                        if energy > limit {
                            found.push(GridImpact {
                                grid: id,
                                block,
                                energy,
                            });
                        }
                    }
                }
            }
        }
        found.sort_by_key(|i| (i.grid, i.block.x, i.block.y, i.block.z));
        found.dedup_by_key(|i| (i.grid, i.block));
        self.impacts.append(&mut found);
    }

    fn freeze(&mut self, id: GridId) {
        let Some(e) = self.grids.get_mut(&id) else {
            return;
        };
        let Some(body) = self.world.bodies.get_mut(e.body) else {
            return;
        };
        e.frozen = Some((gv(body.linvel()), gv(body.angvel())));
        body.set_body_type(RigidBodyType::Fixed, false);
        e.grid.velocity = GridVelocity::default();
    }

    fn unfreeze(&mut self, id: GridId) {
        let Some(e) = self.grids.get_mut(&id) else {
            return;
        };
        let Some((lin, ang)) = e.frozen.take() else {
            return;
        };
        let Some(body) = self.world.bodies.get_mut(e.body) else {
            return;
        };
        body.set_body_type(RigidBodyType::Dynamic, true);
        body.set_linvel(rv(lin), true);
        body.set_angvel(rv(ang), true);
    }

    fn to_rapier_pose(&self, pose: &GridPose) -> Pose {
        let t = pose.position - self.config.origin;
        Pose::from_parts(
            rg::Vec3::new(t.x as f32, t.y as f32, t.z as f32),
            rq(pose.rotation),
        )
    }

    fn write_back(&self, entry: &mut GridEntry) {
        write_back_with(&self.world, self.config.origin, entry);
    }

    /// Makes sure the terrain section `p` has an up-to-date static collider.
    /// Returns whether one was built.
    fn ensure_terrain(&mut self, terrain: &dyn TerrainSource, p: SectionPos) -> bool {
        let tick = self.tick;
        let (section, version) = match terrain.section(p) {
            Some((s, v)) => (Some(s), v),
            None => (None, u64::MAX),
        };
        if let Some(t) = self.terrain.get_mut(&p) {
            t.last_used = tick;
            if t.version == version {
                return false;
            }
            if let Some(h) = t.collider.take() {
                let w = &mut self.world;
                w.colliders
                    .remove(h, &mut w.islands, &mut w.bodies, &mut w.soft_bodies, true);
            }
        }
        let origin = Vec3::new((p.x * 16) as f32, (p.y * 16) as f32, (p.z * 16) as f32)
            - self.config.origin.as_vec3();
        let mut fluid = false;
        let collider = section.and_then(|s| {
            fluid = !s.all_air()
                && (0..world::SECTION_VOLUME)
                    .any(|i| self.fluid.get(usize::from(s.get(i).0)) == Some(&true));
            self.maker.collider(s, origin)
        });
        let collider = collider.map(|c| self.world.colliders.insert(c));
        self.terrain.insert(
            p,
            TerrainEntry {
                version,
                collider,
                fluid,
                last_used: tick,
            },
        );
        true
    }

    fn apply_forces(&mut self, terrain: &dyn TerrainSource) {
        let dim = &self.config.dimension;
        let g = Vec3::new(
            dim.gravity[0] as f32,
            dim.gravity[1] as f32,
            dim.gravity[2] as f32,
        );
        for entry in self.grids.values() {
            let Some(body) = self.world.bodies.get_mut(entry.body) else {
                continue;
            };
            body.reset_forces(false);
            body.reset_torques(false);
            if entry.frozen.is_some() || body.is_sleeping() {
                continue;
            }
            let grid = &entry.grid;
            let mass = grid.mass();
            let props = mass.props();
            let com = props.map_or(DVec3::ZERO, |p| p.center);
            // Radius of gyration: the lever arm of angular drag.
            let gyration = props.map_or(0.0, |p| {
                let i = p.inertia;
                ((i.x_axis.x + i.y_axis.y + i.z_axis.z) / (3.0 * p.mass)).sqrt()
            }) as f32;
            let com_world = grid.pose.to_world(com);
            // Point gravity sources of a space dimension (T4-07): the
            // uniform part is Rapier's gravity, the sources' pull is a force
            // at the center of mass.
            if !dim.sources.is_empty()
                && let Some(p) = props
            {
                let total = dim.gravity_at(com_world.to_array());
                let extra = DVec3::from_array(total) - DVec3::from_array(dim.gravity);
                body.add_force(rv((extra * p.mass).as_vec3()), false);
            }
            let pressure = dim.pressure_at(com_world.y) as f32;
            // Quadratic drag on the cross-section ≈ blocks^(2/3).
            let area = libm::powf(mass.solid as f32, 2.0 / 3.0);
            let k = dim.drag as f32 * pressure * area;
            let v = gv(body.linvel());
            body.add_force(rv(-v * v.length() * k), false);
            let w = gv(body.angvel());
            let r = gyration;
            body.add_torque(rv(-w * w.length() * k * r * r * r), false);
            // Lift blocks: lift × pressure at the lift centroid, upward
            // (against gravity).
            if let Some(lc) = mass.lift_center() {
                let at = grid.pose.to_world(lc);
                let up = -g.normalize_or_zero();
                let f = up * (mass.lift as f32) * dim.pressure_at(at.y) as f32;
                let p = (at - self.config.origin).as_vec3();
                body.add_force_at_point(rv(f), rv(p), false);
            }
        }
        // Buoyancy, only for grids near fluid terrain.
        let fluid_density = dim.fluid_density as f32;
        if fluid_density > 0.0 && self.terrain.values().any(|t| t.fluid) {
            for entry in self.grids.values() {
                if entry.frozen.is_some() {
                    continue;
                }
                let (lo, hi) = swept_aabb(&entry.grid, 0.0);
                let mut near_fluid = false;
                touch_sections(lo, hi, |p| {
                    near_fluid |= self.terrain.get(&p).is_some_and(|t| t.fluid);
                });
                if !near_fluid {
                    continue;
                }
                let (volume, centroid) = submerged(&entry.grid, terrain, &self.fluid, &self.volume);
                if volume <= 0.0 {
                    continue;
                }
                let Some(body) = self.world.bodies.get_mut(entry.body) else {
                    continue;
                };
                if body.is_sleeping() {
                    continue;
                }
                let f = -g * fluid_density * volume as f32;
                let p = (centroid - self.config.origin).as_vec3();
                body.add_force_at_point(rv(f), rv(p), true);
            }
        }
        // Mod forces of this tick.
        for &(id, local, force, torque) in &self.forces {
            let Some(entry) = self.grids.get(&id) else {
                continue;
            };
            if entry.frozen.is_some() {
                continue;
            }
            let Some(body) = self.world.bodies.get_mut(entry.body) else {
                continue;
            };
            if force != Vec3::ZERO {
                let at =
                    (entry.grid.pose.to_world(local.as_dvec3()) - self.config.origin).as_vec3();
                let world_force = entry.grid.pose.rotation * force;
                body.add_force_at_point(rv(world_force), rv(at), true);
            }
            if torque != Vec3::ZERO {
                body.add_torque(rv(torque), true);
            }
        }
        self.forces.clear();
    }
}

impl ColliderMaker {
    /// The compound of merged boxes of a section, placed at `origin` (in the
    /// parent's frame); `None` when nothing in it is solid.
    fn collider(&mut self, section: &Section, origin: Vec3) -> Option<rapier3d::prelude::Collider> {
        let solid = &self.solid;
        let count = solid_mask(
            section,
            |s| solid.get(usize::from(s.0)).copied().unwrap_or(true),
            &mut self.mask,
        );
        if count == 0 {
            return None;
        }
        merge_boxes(&self.mask, &mut self.boxes);
        // Friction and restitution: the mean over the section's solid blocks.
        let (mut f, mut r) = (0.0f32, 0.0f32);
        for i in 0..world::SECTION_VOLUME {
            let s = usize::from(section.get(i).0);
            if self.solid.get(s).copied().unwrap_or(false) {
                f += self.friction[s];
                r += self.restitution[s];
            }
        }
        let n = count as f32;
        let shapes: Vec<(Pose, SharedShape)> = self
            .boxes
            .iter()
            .map(|b| {
                let lo = Vec3::new(
                    f32::from(b.min[0]),
                    f32::from(b.min[1]),
                    f32::from(b.min[2]),
                );
                let hi = Vec3::new(
                    f32::from(b.max[0]),
                    f32::from(b.max[1]),
                    f32::from(b.max[2]),
                );
                let half = (hi - lo) * 0.5;
                (
                    Pose::from_translation(rv(origin + lo + half)),
                    SharedShape::cuboid(half.x, half.y, half.z),
                )
            })
            .collect();
        let builder = if shapes.len() == 1 {
            let (pose, shape) = shapes.into_iter().next()?;
            ColliderBuilder::new(shape).position(pose)
        } else {
            ColliderBuilder::compound(shapes)
        };
        Some(
            builder
                .density(0.0)
                .friction(f / n)
                .restitution(r / n)
                .build(),
        )
    }
}

/// Rebuilds the compound collider of one grid section.
fn rebuild_section(
    w: &mut PhysicsWorld,
    maker: &mut ColliderMaker,
    entry: &mut GridEntry,
    pos: SectionPos,
) {
    if let Some(h) = entry.colliders.remove(&pos) {
        w.colliders
            .remove(h, &mut w.islands, &mut w.bodies, &mut w.soft_bodies, true);
    }
    let Some(section) = entry.grid.section(pos) else {
        return;
    };
    let origin = Vec3::new(
        (pos.x * 16) as f32,
        (pos.y * 16) as f32,
        (pos.z * 16) as f32,
    );
    if let Some(mut collider) = maker.collider(&section.blocks, origin) {
        collider.user_data = u128::from(entry.grid.id().0) + 1;
        let h = w
            .colliders
            .insert_with_parent(collider, entry.body, &mut w.bodies);
        entry.colliders.insert(pos, h);
    }
}

/// Our mass properties onto the body.
fn update_mass(w: &mut PhysicsWorld, entry: &GridEntry) {
    let Some(body) = w.bodies.get_mut(entry.body) else {
        return;
    };
    let props = match entry.grid.mass().props() {
        Some(p) => {
            let i = p.inertia.as_mat3();
            MassProperties::with_inertia_matrix(
                rv(p.center.as_vec3()),
                p.mass as f32,
                rg::Mat3::from_cols_array(&i.to_cols_array()),
            )
        }
        None => MassProperties::default(),
    };
    body.set_additional_mass_properties(props, true);
}

fn write_back_with(world: &PhysicsWorld, origin: DVec3, entry: &mut GridEntry) {
    let Some(body) = world.bodies.get(entry.body) else {
        return;
    };
    let pose = body.position();
    let t = pose.translation;
    entry.grid.pose = GridPose {
        position: origin + DVec3::new(f64::from(t.x), f64::from(t.y), f64::from(t.z)),
        rotation: gq(pose.rotation),
    };
    if entry.frozen.is_none() {
        entry.grid.velocity = GridVelocity {
            linear: gv(body.linvel()),
            angular: gv(body.angvel()),
        };
    }
}

/// Squared distance from the grid to the nearest player, as an orderable key
/// (no players: all equal).
fn distance_key(grid: &Grid, players: &[DVec3]) -> u64 {
    let p = grid.pose.position;
    players
        .iter()
        .map(|q| p.distance_squared(*q))
        .fold(f64::INFINITY, f64::min)
        .min(1e18) as u64
}

/// World AABB of the grid's section bounds at its pose, extended by one tick
/// of motion and `margin`.
fn swept_aabb(grid: &Grid, margin: f64) -> (DVec3, DVec3) {
    let Some((lo, hi)) = grid.section_bounds() else {
        let p = grid.pose.position;
        return (p - margin, p + margin);
    };
    let mut wlo = DVec3::splat(f64::INFINITY);
    let mut whi = DVec3::splat(f64::NEG_INFINITY);
    for i in 0..8 {
        let c = DVec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        );
        let w = grid.pose.to_world(c);
        wlo = wlo.min(w);
        whi = whi.max(w);
    }
    let motion = grid.velocity.linear.as_dvec3() * f64::from(TICK_DT);
    let (mlo, mhi) = (wlo.min(wlo + motion), whi.max(whi + motion));
    (mlo - margin, mhi + margin)
}

fn section_range(lo: DVec3, hi: DVec3) -> (IVec3, IVec3) {
    let f = |v: DVec3| (v / 16.0).floor().as_ivec3();
    (f(lo), f(hi))
}

fn touch_sections(lo: DVec3, hi: DVec3, mut f: impl FnMut(SectionPos)) {
    let (a, b) = section_range(lo, hi);
    for y in a.y..=b.y {
        for z in a.z..=b.z {
            for x in a.x..=b.x {
                f(SectionPos { x, y, z });
            }
        }
    }
}

/// Submerged volume of a grid and its centroid (world): the volume of every
/// block whose center is inside a fluid block.
fn submerged(
    grid: &Grid,
    terrain: &dyn TerrainSource,
    fluid: &[bool],
    volume: &[f32],
) -> (f64, DVec3) {
    let mut v = 0.0f64;
    let mut moment = DVec3::ZERO;
    for (pos, section) in grid.sections() {
        if section.blocks.all_air() {
            continue;
        }
        for i in 0..world::SECTION_VOLUME {
            let s = usize::from(section.blocks.get(i).0);
            let bv = f64::from(volume.get(s).copied().unwrap_or(0.0));
            if bv <= 0.0 {
                continue;
            }
            let (x, y, z) = super::cell_of_index(i);
            let local = DVec3::new(
                f64::from(pos.x * 16 + x) + 0.5,
                f64::from(pos.y * 16 + y) + 0.5,
                f64::from(pos.z * 16 + z) + 0.5,
            );
            let w = grid.pose.to_world(local);
            let b = w.floor().as_ivec3();
            let bp = BlockPos::new(b.x, b.y, b.z);
            let in_fluid = terrain.section(bp.section()).is_some_and(|(sec, _)| {
                fluid
                    .get(usize::from(sec.get(bp.index_in_section()).0))
                    .copied()
                    .unwrap_or(false)
            });
            if in_fluid {
                v += bv;
                moment += w * bv;
            }
        }
    }
    if v > 0.0 {
        (v, moment / v)
    } else {
        (0.0, DVec3::ZERO)
    }
}
