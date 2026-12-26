//! One region (T2-06, ADR-0008): a separate `bevy_ecs::World` holding its
//! players, plus the live columns of its territory.
//!
//! A region's tick reads and writes only its own players and columns, and
//! reads the node's shared state (registry, physics, the encoded-column
//! cache) immutably, so regions tick in parallel without locks. What crosses
//! regions — block changes seen by players of other regions, cache updates,
//! column requests — goes out in [`RegionOutput`] and is handled by the node
//! in `Exchange`, between region ticks.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use bevy_ecs::prelude::{Component, Entity};
use glam::DVec3;
use modhost::Phase;
use protocol::{
    Angle8, BlockChange, BlockXyz, Buttons, Correction, Intent, InventoryAction, Look,
    MAX_BLOCK_CHANGES, Message, NetId, ServerEvent, Spawn, WireStack,
};
use sim::inventory::{Action, GameMode, Inventory, ItemStack};
use sim::physics::{MapBlocks, PhysicsConfig, PlayerBody, step};
use tokio::sync::mpsc::UnboundedSender;
use world::coords::BlockPos;
use world::map::DirtyKind;
use world::registry::Collision;
use world::{BlockStateId, ColumnPos, Registry, WorldMap};

use crate::entities::{
    Grid, MAX_PATH_REQUESTS_PER_TICK, MAX_PATHS_IN_FLIGHT, NEAR_BLOCKS, PathRequest, WALKER_KIND,
    Walker, decision_interval,
};
use crate::game::{Edit, MAX_STREAMS, ToConn, UNLOAD_MARGIN};
use crate::input::{apply_fly_steps, correction, flags, frame_hash, physics_input, wire_yaw};
use crate::partition::RegionId;
use crate::players::{SavedPlayer, SavedStack};
use crate::replication::{Candidate, EntityState, Replicator, quantize};

/// Intents a player may queue; older ones are dropped (a flooding or
/// stalled client cannot grow server memory).
pub(crate) const MAX_QUEUED_INTENTS: usize = 40;
/// Intents applied per tick at most: one is normal, more catch up after
/// jitter, never so many that a client moves faster than it could.
const MAX_INTENTS_PER_TICK: usize = 3;
/// How far beyond the movement profile's reach an edit may be: the server's
/// view of the player lags the client's by up to a round trip.
const REACH_TOLERANCE: f64 = 1.5;

/// A connected player: an entity of its region's ECS world.
#[derive(Component)]
pub struct Player {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) net_id: NetId,
    /// Pending correction: resent every tick until the client's hashes agree.
    pub(crate) correction: Option<Correction>,
    pub(crate) replicator: Replicator,
    /// The grid the player rides and its body in grid coordinates
    /// (`body` is then its place in the world).
    pub(crate) ride: Option<Ride>,
    /// The client asked for far-LOD tiles, so it is told when they change
    /// (T2-12).
    pub(crate) wants_lod_tiles: bool,
    /// The same for voxel LOD sections.
    pub(crate) wants_lod_sections: bool,
    /// Grids the client holds, with the block revision it was sent.
    pub(crate) grids_known: BTreeMap<u64, u64>,
    pub(crate) out: UnboundedSender<ToConn>,
    pub(crate) body: PlayerBody,
    pub(crate) yaw: f64,
    pub(crate) pitch: f64,
    pub(crate) fly_speed: f64,
    pub(crate) spawned: bool,
    pub(crate) intents: VecDeque<Intent>,
    pub(crate) last_tick: Option<u32>,
    pub(crate) sent: HashSet<ColumnPos>,
    pub(crate) in_flight: usize,
    /// The column the player had every column around when last checked
    /// (no scan needed while it stays there).
    pub(crate) complete_at: Option<ColumnPos>,
    /// Columns streamed around this player: the client's render distance
    /// + 2 (`ClientEvent::ViewDistance`, T1-30), at most the world's view.
    pub(crate) view: i32,
    /// Game mode (T1-58).
    pub(crate) mode: GameMode,
    /// Items (T1-58).
    pub(crate) inventory: Inventory,
    /// `seq` of the last `Dig`, `Place` or `Inventory` event handled.
    pub(crate) inv_ack: u32,
    /// The inventory (or its ack) changed since it was last sent.
    pub(crate) inv_dirty: bool,
    /// Inside an instance (T4-09): the dimension and position it came from,
    /// which is what is saved and where it returns.
    pub(crate) return_to: Option<(String, [f64; 3])>,
    /// Component values of this player, only while it travels between
    /// worlds (T3-03).
    pub(crate) mod_data: Vec<modhost::Record>,
}

/// The intent as the server applies it: no flight toggle in a mode without
/// flight (T1-58; the client masks the same bit before predicting).
pub(crate) fn mode_intent(i: &Intent, mode: GameMode) -> Intent {
    let mut i = *i;
    if !mode.may_fly() {
        i.buttons.0 &= !Buttons::FLY_TOGGLE;
    }
    i
}

/// The wire form of an inventory (server state numbers, T1-58).
pub(crate) fn wire_slots(inv: &Inventory) -> Vec<WireStack> {
    inv.slots()
        .iter()
        .map(|s| {
            s.map_or(WireStack::default(), |s| WireStack {
                state: s.item.0,
                count: s.count,
            })
        })
        .collect()
}

/// The inventory action of a wire action (server state numbers).
fn inventory_action(a: InventoryAction) -> Action {
    match a {
        InventoryAction::Move { from, to, count } => Action::Move { from, to, count },
        InventoryAction::Set { slot, stack } => Action::Set {
            slot,
            stack: (stack.count > 0).then_some(ItemStack {
                item: BlockStateId(stack.state),
                count: stack.count,
            }),
        },
    }
}

/// An inventory from a saved player (unknown items are dropped).
pub(crate) fn load_inventory(saved: &[SavedStack], registry: &Registry) -> Inventory {
    let mut inv = Inventory::new();
    for s in saved {
        if let Some(item) = registry.state_id(&s.item).filter(|&i| registry.is_item(i)) {
            inv.put(
                usize::from(s.slot),
                Some(ItemStack {
                    item,
                    count: s.count,
                }),
            );
        }
    }
    inv
}

impl Player {
    /// The column the player stands in.
    #[must_use]
    pub fn column(&self) -> ColumnPos {
        ColumnPos {
            x: (self.body.pos.x / 16.0).floor() as i32,
            z: (self.body.pos.z / 16.0).floor() as i32,
        }
    }

    pub(crate) fn saved(&self, registry: &Registry) -> SavedPlayer {
        SavedPlayer {
            pos: self.body.pos.to_array(),
            yaw: self.yaw,
            pitch: self.pitch,
            flying: self.body.flying,
            ride: self.ride.map(|r| crate::players::SavedRide {
                grid: r.grid,
                pos: r.body.pos.to_array(),
            }),
            fly_speed: self.fly_speed,
            dimension: None,
            game_mode: Some(self.mode.name().to_owned()),
            inventory: self
                .inventory
                .slots()
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let s = (*s)?;
                    Some(SavedStack {
                        slot: u8::try_from(i).ok()?,
                        item: registry.name(s.item)?.to_owned(),
                        count: s.count,
                    })
                })
                .collect(),
        }
    }

    /// Sends the player its game mode and inventory (after a spawn).
    pub(crate) fn send_mode_and_items(&mut self) {
        let _ = self.out.send(ToConn::Event(ServerEvent::GameMode {
            mode: self.mode.to_wire(),
        }));
        let _ = self.out.send(ToConn::Event(ServerEvent::Inventory {
            ack: self.inv_ack,
            slots: wire_slots(&self.inventory),
        }));
        self.inv_dirty = false;
    }
}

/// A queued edit.
pub struct EditRequest {
    /// The editing player.
    pub id: String,
    /// Their sequence number.
    pub seq: u32,
    /// The cell.
    pub pos: BlockPos,
    /// What to do.
    pub edit: Edit,
    /// `false` if the connection's rate limit refused it.
    pub allowed: bool,
}

/// A player aboard a moving grid (T4-05).
#[derive(Clone, Copy, Debug)]
pub struct Ride {
    /// The grid.
    pub grid: u64,
    /// The body in grid coordinates.
    pub body: PlayerBody,
}

/// A moving grid at the end of the previous tick (T4-05).
#[derive(Clone, Copy, Debug)]
pub struct GridSnapshot {
    /// Grid id.
    pub id: u64,
    /// World position of its local origin corner.
    pub position: DVec3,
    /// Local to world rotation.
    pub rotation: glam::Quat,
    /// World position of its center of mass.
    pub center: DVec3,
    /// Whether it lies still (its pose is then sent rarely).
    pub still: bool,
}

/// What the node shares with every region during `Simulate` (read-only).
pub struct Shared<'a> {
    /// Block registry.
    pub registry: &'a Registry,
    /// Movement profile.
    pub physics: &'a PhysicsConfig,
    /// Swim blocks.
    pub swim: &'a [BlockStateId],
    /// Streamed column radius.
    pub view: i32,
    /// Encoded column messages of every loaded column.
    pub cache: &'a HashMap<ColumnPos, Arc<[u8]>>,
    /// This tick's snapshot number.
    pub snapshot: u32,
    /// World spawn (x, z) for new players.
    pub spawn: [f64; 2],
    /// Column offsets within the view radius, nearest first.
    pub offsets: &'a [(i32, i32)],
    /// Every player and entity at the end of the previous tick (those of
    /// other regions are replicated from this snapshot: one tick late, no
    /// lock).
    pub players: &'a [PlayerSnapshot],
    /// Every grid at the end of the previous tick, sorted by id.
    pub grids: &'a [GridSnapshot],
    /// The node's tick counter.
    pub tick: u64,
    /// Zones, when the build runs the `zones` capability (T4-08).
    pub zones: Option<&'a Arc<world::zones::ZoneIndex>>,
    /// This world's dimension index (T4-02), tagged on what is sent.
    pub dimension: u8,
    /// The mods of the build, if any has server code (T3-03).
    pub mods: Option<&'a crate::mods::ModRuntime>,
}

/// A player as replicated, with its region.
#[derive(Clone, Copy, Debug)]
pub struct PlayerSnapshot {
    /// Network identity.
    pub net_id: NetId,
    /// Feet position.
    pub pos: DVec3,
    /// Replicated state.
    pub state: EntityState,
    /// Owning region.
    pub region: RegionId,
}

impl PlayerSnapshot {
    /// The snapshot of a walker.
    #[must_use]
    pub fn of_walker(w: &Walker, region: RegionId) -> Self {
        let yaw = Angle8::from_radians(w.yaw as f32);
        Self {
            net_id: w.net_id,
            pos: w.body.pos,
            state: EntityState {
                kind: WALKER_KIND,
                pos: quantize(w.body.pos.to_array()),
                frame: 0,
                look: Look {
                    yaw,
                    pitch: Angle8(0),
                    head_yaw: yaw,
                },
                flags: flags(&w.body),
            },
            region,
        }
    }

    /// The snapshot of a spawned player.
    #[must_use]
    pub fn of(p: &Player, region: RegionId) -> Self {
        let a = |r: f64| Angle8::from_radians(r as f32);
        Self {
            net_id: p.net_id,
            pos: p.body.pos,
            state: EntityState {
                kind: 0,
                pos: quantize(p.ride.map_or(p.body, |r| r.body).pos.to_array()),
                frame: p.ride.map_or(0, |r| r.grid),
                look: Look {
                    yaw: a(p.yaw),
                    pitch: a(p.pitch),
                    head_yaw: a(p.yaw),
                },
                flags: flags(&p.body),
            },
            region,
        }
    }
}

/// What a region's tick hands back to the node.
#[derive(Default)]
pub struct RegionOutput {
    /// Columns its players should see that the node has not loaded, with a
    /// priority (lower first): the distance from where each player will be
    /// in a moment, so terrain ahead of fast players loads first (T2-10).
    pub needs: Vec<(i32, ColumnPos)>,
    /// Player-ticks spent at the edge of the loaded world (held: the 3×3
    /// columns around them, or the 5×5 ahead, not loaded yet).
    pub held: u64,
    /// Accepted block changes (players of other regions may have the column).
    pub changes: Vec<(ColumnPos, BlockChange)>,
    /// Corrections issued.
    pub corrections: u64,
    /// New path requests (at most `MAX_PATH_REQUESTS_PER_TICK`).
    pub path_requests: Vec<PathRequest>,
    /// AI decisions taken.
    pub decisions: u64,
    /// Entities simulated (physics) this tick.
    pub simulated: u64,
    /// Time the tick took.
    pub time: std::time::Duration,
    /// Player steps undone because they entered a zone that denies entry.
    pub zone_refusals: u64,
    /// Grid physics time this tick, ms (capability `moving_grids`).
    pub grid_ms: f64,
    /// Fragile grid blocks hit hard enough to break.
    #[cfg(feature = "moving_grids")]
    pub(crate) impacts: Vec<sim::grids::GridImpact>,
    /// Events and messages for the next tick, by the column they happened
    /// at or are addressed to (T3-03).
    pub mail: Vec<(ColumnPos, crate::mods::Mail)>,
    /// What mods asked of the world (engine:api 0.2).
    pub(crate) effects: Vec<modhost::Effect>,
}

/// One region.
pub struct Region {
    pub(crate) id: RegionId,
    pub(crate) ecs: bevy_ecs::world::World,
    /// Players by ID (sorted: deterministic order everywhere).
    pub(crate) index: BTreeMap<String, Entity>,
    pub(crate) map: WorldMap,
    pub(crate) edits: Vec<EditRequest>,
    pub(crate) unsaved: HashSet<ColumnPos>,
    pub(crate) out: RegionOutput,
    /// Simulated entities by network ID.
    pub(crate) walkers: BTreeMap<NetId, Entity>,
    dirty: Vec<world::coords::SectionPos>,
    /// Its moving grids and their Rapier world, created with the first grid
    /// (capability `moving_grids`, T4-03).
    #[cfg(feature = "moving_grids")]
    pub(crate) grids: Option<sim::grids::GridWorld>,
    /// What mods need here (T3-03); empty without mods.
    pub(crate) mods: crate::region_mods::RegionMods,
}

impl Region {
    /// An empty region.
    #[must_use]
    pub fn new(id: RegionId, registry: Arc<Registry>, bounds: world::WorldBounds) -> Self {
        Self {
            id,
            ecs: bevy_ecs::world::World::new(),
            index: BTreeMap::new(),
            map: WorldMap::new(registry, bounds),
            edits: Vec::new(),
            unsaved: HashSet::new(),
            out: RegionOutput::default(),
            walkers: BTreeMap::new(),
            dirty: Vec::new(),
            #[cfg(feature = "moving_grids")]
            grids: None,
            mods: Default::default(),
        }
    }

    /// Adds a simulated entity.
    pub fn insert_walker(&mut self, w: Walker) {
        let id = w.net_id;
        let e = self.ecs.spawn(w).id();
        self.walkers.insert(id, e);
    }

    /// Removes a simulated entity.
    pub fn take_walker(&mut self, id: NetId) -> Option<Walker> {
        let e = self.walkers.remove(&id)?;
        let mut entity = self.ecs.get_entity_mut(e).ok()?;
        let w = entity.take::<Walker>();
        entity.despawn();
        w
    }

    /// A simulated entity, to change.
    pub fn walker_mut(&mut self, id: NetId) -> Option<bevy_ecs::world::Mut<'_, Walker>> {
        let e = *self.walkers.get(&id)?;
        self.ecs.get_mut::<Walker>(e)
    }

    /// Simulated entities (sorted by ID).
    pub fn walkers(&self) -> impl Iterator<Item = &Walker> {
        self.walkers
            .values()
            .filter_map(|&e| self.ecs.get::<Walker>(e))
    }

    /// The region's ID.
    #[must_use]
    pub fn id(&self) -> RegionId {
        self.id
    }

    /// Player IDs in this region, sorted.
    pub fn player_ids(&self) -> impl Iterator<Item = &str> {
        self.index.keys().map(String::as_str)
    }

    /// Live columns.
    #[must_use]
    pub fn live_columns(&self) -> usize {
        self.map.len()
    }

    /// Adds a player entity.
    pub fn insert(&mut self, p: Player) {
        let id = p.id.clone();
        let e = self.ecs.spawn(p).id();
        self.index.insert(id, e);
    }

    /// Removes a player entity and returns its component.
    pub fn take(&mut self, id: &str) -> Option<Player> {
        let e = self.index.remove(id)?;
        let mut entity = self.ecs.get_entity_mut(e).ok()?;
        let p = entity.take::<Player>();
        entity.despawn();
        p
    }

    /// Removes a leaving player after applying the intents it already sent
    /// (they arrived before its `Leave`), so the saved position is the one
    /// the client ended at.
    pub fn take_leaving(
        &mut self,
        id: &str,
        physics: &PhysicsConfig,
        swim: &[BlockStateId],
    ) -> Option<Player> {
        let mut p = self.take(id)?;
        if p.spawned {
            let world = MapBlocks {
                map: &self.map,
                swim,
            };
            while let Some(i) = p.intents.pop_front() {
                let i = mode_intent(&i, p.mode);
                p.fly_speed =
                    apply_fly_steps(p.fly_speed, i.fly_speed_steps, physics.fly_speed_range);
                step(
                    &mut p.body,
                    &physics_input(&i, p.fly_speed),
                    physics,
                    &world,
                );
                p.yaw = wire_yaw(&i);
                p.pitch = f64::from(i.pitch.to_signed_radians());
            }
        }
        Some(p)
    }

    /// A player, read-only.
    #[must_use]
    pub fn player(&self, id: &str) -> Option<&Player> {
        self.ecs.get::<Player>(*self.index.get(id)?)
    }

    /// A player, to change.
    pub fn player_mut(&mut self, id: &str) -> Option<bevy_ecs::world::Mut<'_, Player>> {
        let e = *self.index.get(id)?;
        self.ecs.get_mut::<Player>(e)
    }

    /// Sends a player its spawn.
    pub(crate) fn send_spawn(p: &mut Player, bounds: world::WorldBounds, view: i32, dimension: u8) {
        p.spawned = true;
        // The client starts the dimension without grids.
        p.grids_known.clear();
        p.ride = None;
        let _ = p.out.send(ToConn::Spawn(Spawn {
            tick: 0,
            position: p.body.pos.to_array(),
            yaw: p.yaw as f32,
            pitch: p.pitch as f32,
            min_section_y: bounds.min_section_y,
            section_count: bounds.section_count,
            flying: p.body.flying,
            fly_speed: p.fly_speed,
            view_distance: view.clamp(2, 255) as u8,
            dimension,
        }));
        p.send_mode_and_items();
    }

    /// One `Simulate` step of this region.
    pub fn tick(&mut self, sh: &Shared<'_>) {
        let start = std::time::Instant::now();
        self.out = RegionOutput::default();
        let ids: Vec<Entity> = self.index.values().copied().collect();
        self.spawn_waiting(&ids, sh);
        let mut edited = HashSet::new();
        let mut mods = self.begin_mods(sh);
        if let Some(mods) = &mut mods {
            self.mod_phase(mods, Phase::PreTick, sh, &mut edited);
        }
        self.move_players(&ids, sh);
        #[cfg(feature = "moving_grids")]
        self.tick_grids(&ids);
        self.tick_walkers(&ids, sh);
        if let Some(mods) = &mut mods {
            self.mod_phase(mods, Phase::Simulate, sh, &mut edited);
        }
        let acks = self.apply_edits(sh, &mut edited);
        if let Some(mods) = &mut mods {
            self.mod_phase(mods, Phase::PostTick, sh, &mut edited);
        }
        if let Some(mods) = mods {
            mods.finish();
        }
        self.send_changes(sh, acks);
        self.stream(&ids, sh, &edited);
        self.replicate(&ids, sh);
        self.dirty.clear();
        self.map.take_dirty(DirtyKind::Save, &mut self.dirty);
        for s in &self.dirty {
            self.unsaved.insert(ColumnPos::of_section(*s));
        }
        // Meshing and light are the clients' (ADR-0011).
        self.map.take_dirty(DirtyKind::Mesh, &mut self.dirty);
        self.map.take_dirty(DirtyKind::Light, &mut self.dirty);
        self.out.time = start.elapsed();
    }

    /// Whether the region simulates grids now.
    #[must_use]
    pub fn has_grids(&self) -> bool {
        #[cfg(feature = "moving_grids")]
        {
            self.grids.as_ref().is_some_and(|g| !g.is_empty())
        }
        #[cfg(not(feature = "moving_grids"))]
        {
            false
        }
    }

    /// One 20 Hz grid physics step against this region's live columns
    /// (ADR-0019 §2); players choose which grids freeze over budget.
    #[cfg(feature = "moving_grids")]
    fn tick_grids(&mut self, ids: &[Entity]) {
        let Some(grids) = self.grids.as_mut().filter(|g| !g.is_empty()) else {
            return;
        };
        let players: Vec<DVec3> = ids
            .iter()
            .filter_map(|&e| self.ecs.get::<Player>(e))
            .filter(|p| p.spawned)
            .map(|p| p.body.pos)
            .collect();
        self.out.grid_ms = grids.step(&self.map, &players).physics_ms;
        grids.take_impacts(&mut self.out.impacts);
        for &e in ids {
            let Some(mut p) = self.ecs.get_mut::<Player>(e) else {
                continue;
            };
            let Some(r) = p.ride else { continue };
            match grids.grid(sim::grids::GridId(r.grid)) {
                Some(g) => p.body.pos = sim::grids::ride::to_world(&g.pose, r.body.pos),
                None => p.ride = None,
            }
        }
    }

    /// Entities: physics and path following every tick, decisions at the
    /// LOD interval, path requests within the per-tick budget.
    fn tick_walkers(&mut self, players: &[Entity], sh: &Shared<'_>) {
        if self.walkers.is_empty() {
            return;
        }
        let mut eyes: Vec<DVec3> = players
            .iter()
            .filter_map(|&e| self.ecs.get::<Player>(e))
            .filter(|p| p.spawned)
            .map(|p| p.body.pos)
            .collect();
        eyes.extend(
            sh.players
                .iter()
                .filter(|s| s.state.kind == 0 && s.region != self.id)
                .map(|s| s.pos),
        );
        let mut in_flight = self.walkers().filter(|w| w.waiting).count();
        let world = MapBlocks {
            map: &self.map,
            swim: sh.swim,
        };
        let ids: Vec<Entity> = self.walkers.values().copied().collect();
        for e in ids {
            let Some(mut w) = self.ecs.get_mut::<Walker>(e) else {
                continue;
            };
            let w = &mut *w;
            if !w.placed {
                let c = w.cell();
                match self.map.height(c.x, c.z) {
                    Some(h) => {
                        w.body.pos.y = f64::from(h);
                        w.placed = true;
                    }
                    None => continue, // its column is not live yet
                }
            }
            // Decisions at the LOD interval.
            if sh.tick >= w.next_decision && !w.waiting {
                let nearest = eyes
                    .iter()
                    .map(|p| p.distance(w.body.pos))
                    .fold(f64::INFINITY, f64::min);
                w.next_decision = sh.tick + decision_interval(nearest);
                self.out.decisions += 1;
                let stuck = w.stuck > 40;
                if (w.idle() || stuck)
                    && w.body.on_ground
                    && self.out.path_requests.len() < MAX_PATH_REQUESTS_PER_TICK
                    && in_flight < MAX_PATHS_IN_FLIGHT
                {
                    let start = w.cell();
                    let goal = w.pick_goal();
                    self.out.path_requests.push(PathRequest {
                        net_id: w.net_id,
                        start,
                        goal,
                        grid: Grid::snapshot(&self.map, sh.registry, start),
                        near: nearest <= NEAR_BLOCKS,
                    });
                    w.waiting = true;
                    w.requested_at = sh.tick;
                    w.path.clear();
                    w.next = 0;
                    w.stuck = 0;
                    in_flight += 1;
                }
            }
            // Every tick: follow the path and move.
            let input = w.steer();
            step(&mut w.body, &input, sh.physics, &world);
            self.out.simulated += 1;
        }
    }

    fn spawn_waiting(&mut self, ids: &[Entity], sh: &Shared<'_>) {
        let Some(h) = self.map.height(sh.spawn[0] as i32, sh.spawn[1] as i32) else {
            return;
        };
        let bounds = self.map.bounds();
        for &e in ids {
            if let Some(mut p) = self.ecs.get_mut::<Player>(e)
                && !p.spawned
            {
                p.body.pos.y = f64::from(h);
                Self::send_spawn(&mut p, bounds, sh.view, sh.dimension);
                if sh.mods.is_some() {
                    let event = modhost::Event::PlayerJoined(p.net_id.0);
                    self.mods.events.push(event);
                }
            }
        }
    }

    fn move_players(&mut self, ids: &[Entity], sh: &Shared<'_>) {
        let world = MapBlocks {
            map: &self.map,
            swim: sh.swim,
        };
        for &e in ids {
            let Some(mut p) = self.ecs.get_mut::<Player>(e) else {
                continue;
            };
            if !p.spawned {
                continue;
            }
            // Hold the player until the ground around them is loaded (the
            // client does the same before it sends any intent).
            let c = p.column();
            let ready = (-1..=1).all(|dx| {
                (-1..=1).all(|dz| {
                    self.map
                        .column(ColumnPos {
                            x: c.x + dx,
                            z: c.z + dz,
                        })
                        .is_some()
                })
            });
            if !ready {
                // Backpressure: the authoritative player waits for terrain;
                // its intents stay queued (T2-10).
                if !p.intents.is_empty() {
                    self.out.held += 1;
                }
                continue;
            }
            let edge = (-2..=2).any(|dx| {
                (-2..=2).any(|dz| {
                    self.map
                        .column(ColumnPos {
                            x: c.x + dx,
                            z: c.z + dz,
                        })
                        .is_none()
                })
            });
            if edge && !p.intents.is_empty() {
                self.out.held += 1;
            }
            let p = &mut *p;
            for _ in 0..MAX_INTENTS_PER_TICK {
                let Some(i) = p.intents.pop_front() else {
                    break;
                };
                let i = mode_intent(&i, p.mode);
                p.fly_speed =
                    apply_fly_steps(p.fly_speed, i.fly_speed_steps, sh.physics.fly_speed_range);
                let before = p.body;
                let input = physics_input(&i, p.fly_speed);
                // Aboard a grid the step runs against its blocks, in its
                // coordinates.
                #[cfg(feature = "moving_grids")]
                let rode = ride_step(p, &input, sh, self.grids.as_ref());
                #[cfg(not(feature = "moving_grids"))]
                let rode = false;
                if !rode {
                    step(&mut p.body, &input, sh.physics, &world);
                    #[cfg(feature = "moving_grids")]
                    try_board(p, before.pos, sh, self.grids.as_ref());
                }
                // Zone entry (T4-08): a step from an allowed cell into a
                // denied one is undone; the hash check below corrects the
                // client. A player already inside may move and leave.
                if p.ride.is_none()
                    && let Some(z) = sh.zones
                    && !z.may_enter(feet_cell(p.body.pos), &p.name)
                    && z.may_enter(feet_cell(before.pos), &p.name)
                {
                    p.body = before;
                    p.body.vel = DVec3::ZERO;
                    self.out.zone_refusals += 1;
                }
                // Reconciliation: a correction only when the prediction differs.
                let (mine, frame) = p.ride.map_or((p.body, 0), |r| (r.body, r.grid));
                if frame_hash(&mine, p.fly_speed, frame) == i.state_hash {
                    if p.correction.is_some_and(|c| i.tick > c.tick) {
                        p.correction = None; // the client has applied it
                    }
                } else {
                    if p.correction.is_none() {
                        self.out.corrections += 1;
                    }
                    let mut c = correction(i.tick, &mine, p.fly_speed);
                    c.frame = frame;
                    p.correction = Some(c);
                }
                #[cfg(feature = "moving_grids")]
                let turn = ride_yaw(p, self.grids.as_ref());
                #[cfg(not(feature = "moving_grids"))]
                let turn = 0.0;
                p.yaw = wire_yaw(&i) + turn;
                p.pitch = f64::from(i.pitch.to_signed_radians());
                p.last_tick = Some(i.tick);
                if p.intents.len() <= 1 {
                    // Normal pace: one per tick; catch up only when behind.
                    break;
                }
            }
        }
    }

    /// Validates and applies this tick's edits in arrival order, then sends
    /// the edited columns in `edited`. Returns the acks of the edits, which
    /// [`Self::send_changes`] sends after the changes; `None` without edits.
    fn apply_edits(
        &mut self,
        sh: &Shared<'_>,
        edited: &mut HashSet<ColumnPos>,
    ) -> Option<HashMap<String, Vec<ServerEvent>>> {
        if self.edits.is_empty() {
            return None;
        }
        let mut acks: HashMap<String, Vec<ServerEvent>> = HashMap::new();
        let edits = std::mem::take(&mut self.edits);
        let is_item = |s: BlockStateId| sh.registry.is_item(s);
        for r in edits {
            if let Edit::Inventory(a) = r.edit {
                if let Some(mut p) = self.player_mut(&r.id).filter(|p| p.spawned) {
                    let p = &mut *p;
                    if r.allowed {
                        p.inventory.apply(&inventory_action(a), p.mode, is_item);
                    }
                    p.inv_ack = r.seq;
                    p.inv_dirty = true;
                }
                continue;
            }
            let current = self.map.get_block(r.pos);
            let mut accepted = r.allowed && self.check_edit(&r.id, r.pos, r.edit, sh);
            if let Some(mut p) = self.player_mut(&r.id) {
                let p = &mut *p;
                // Survival (T1-58): a placed block uses an item of its slot.
                if accepted && let Edit::Place(s, slot) = r.edit {
                    accepted = p.inventory.apply(
                        &Action::Use {
                            slot,
                            item: BlockStateId(s),
                        },
                        p.mode,
                        is_item,
                    );
                }
                p.inv_ack = r.seq;
                p.inv_dirty = true;
            }
            if accepted {
                let state = match r.edit {
                    Edit::Dig => BlockStateId::AIR,
                    Edit::Place(s, _) => BlockStateId(s),
                    Edit::Inventory(_) => continue,
                };
                if self.map.set_block(r.pos, state).is_ok() {
                    // Survival: digging gives the block's drop, if it fits.
                    if r.edit == Edit::Dig
                        && let Some(item) = current.and_then(|c| sh.registry.drop_of(c))
                        && let Some(mut p) = self.player_mut(&r.id)
                    {
                        let p = &mut *p;
                        p.inventory.apply(&Action::Gain { item }, p.mode, is_item);
                    }
                    let c = ColumnPos::of_block(r.pos);
                    edited.insert(c);
                    if sh.mods.is_some()
                        && let Some(who) = self.player(&r.id).map(|p| p.net_id.0)
                    {
                        let pos = modhost::BlockPos {
                            x: r.pos.x,
                            y: r.pos.y,
                            z: r.pos.z,
                        };
                        let event = match r.edit {
                            Edit::Dig => modhost::Event::BlockBroken((
                                who,
                                pos,
                                current.unwrap_or(BlockStateId::AIR).0,
                            )),
                            _ => modhost::Event::BlockPlaced((who, pos, state.0)),
                        };
                        self.out.mail.push((c, crate::mods::Mail::Event(event)));
                    }
                    self.out.changes.push((
                        c,
                        BlockChange {
                            pos: r.pos.into(),
                            state: state.0,
                        },
                    ));
                }
            }
            acks.entry(r.id).or_default().push(ServerEvent::BlockAck {
                seq: r.seq,
                accepted,
            });
        }
        Some(acks)
    }

    /// Sends this region's players the tick's changes in columns they have
    /// (players' edits and mods' writes, in order), then the acks of their own
    /// edits: the events stream is ordered, so a client sees the
    /// authoritative state before it resolves its prediction.
    fn send_changes(&mut self, sh: &Shared<'_>, acks: Option<HashMap<String, Vec<ServerEvent>>>) {
        // Nothing to say without edits (which may only have changed an
        // inventory) and without mods' writes.
        if acks.is_none() && self.out.changes.is_empty() {
            return;
        }
        let mut acks = acks.unwrap_or_default();
        for (id, &e) in &self.index {
            let Some(mut p) = self.ecs.get_mut::<Player>(e) else {
                continue;
            };
            let mine: Vec<BlockChange> = self
                .out
                .changes
                .iter()
                .filter(|(c, _)| p.sent.contains(c))
                .map(|(_, b)| *b)
                .collect();
            for chunk in mine.chunks(MAX_BLOCK_CHANGES) {
                let _ = p.out.send(ToConn::Event(ServerEvent::BlockChanges {
                    dimension: sh.dimension,
                    changes: chunk.to_vec(),
                }));
            }
            for a in acks.remove(id).unwrap_or_default() {
                let _ = p.out.send(ToConn::Event(a));
            }
            if p.inv_dirty {
                p.inv_dirty = false;
                let _ = p.out.send(ToConn::Event(ServerEvent::Inventory {
                    ack: p.inv_ack,
                    slots: wire_slots(&p.inventory),
                }));
            }
        }
    }

    /// Whether `id` may make this edit: spawned, within reach, the cell
    /// loaded, digging something, placing a real block into air or a fluid
    /// and not into another player.
    fn check_edit(&self, id: &str, pos: BlockPos, edit: Edit, sh: &Shared<'_>) -> bool {
        let Some(p) = self.player(id).filter(|p| p.spawned) else {
            return false;
        };
        let Some(current) = self.map.get_block(pos) else {
            return false; // not loaded or outside the world height
        };
        // Build rights of zones (T4-08).
        if let Some(z) = sh.zones
            && !z.may_build(pos, &p.name)
        {
            return false;
        }
        let eye = p.body.eye(sh.physics);
        let center = DVec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        if eye.distance(center) > sh.physics.reach + REACH_TOLERANCE {
            return false;
        }
        match edit {
            Edit::Inventory(_) => false,
            Edit::Dig => current != BlockStateId::AIR,
            Edit::Place(s, _) => {
                let state = BlockStateId(s);
                if state == BlockStateId::AIR
                    || !sh.registry.contains(state)
                    || (current != BlockStateId::AIR && !sh.swim.contains(&current))
                {
                    return false;
                }
                if sh.registry.props(state).collision == Collision::None {
                    return true;
                }
                // The editor checked itself on its side; here no other player
                // may end up inside the block. Players of other regions are
                // farther than the buffer.
                let min = DVec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
                let max = min + DVec3::ONE;
                self.index
                    .iter()
                    .filter(|(other, _)| other.as_str() != id)
                    .filter_map(|(_, &e)| self.ecs.get::<Player>(e))
                    .filter(|q| q.spawned)
                    .all(|q| {
                        let b = q.body.aabb(sh.physics);
                        !(0..3).all(|a| b.max[a] > min[a] && b.min[a] < max[a])
                    })
            }
        }
    }

    fn stream(&mut self, ids: &[Entity], sh: &Shared<'_>, edited: &HashSet<ColumnPos>) {
        let mut needs: HashMap<ColumnPos, i32> = HashMap::new();
        for &e in ids {
            let Some(mut p) = self.ecs.get_mut::<Player>(e) else {
                continue;
            };
            if !p.spawned {
                continue;
            }
            let center = p.column();
            let view = p.view.clamp(2, sh.view);
            if p.complete_at == Some(center) {
                continue;
            }
            // Where the player will be in two seconds (velocity is per tick).
            let ahead = p.body.pos + p.body.vel * (2.0 * f64::from(crate::game::TICK_RATE));
            let ahead = ColumnPos {
                x: (ahead.x / 16.0).floor() as i32,
                z: (ahead.z / 16.0).floor() as i32,
            };
            // Forget what left the view (with a margin).
            let far: Vec<ColumnPos> = p
                .sent
                .iter()
                .copied()
                .filter(|&c| chebyshev(c, center) > view + UNLOAD_MARGIN)
                .collect();
            for c in far {
                p.sent.remove(&c);
                let _ = p.out.send(ToConn::Event(ServerEvent::ForgetColumn {
                    dimension: sh.dimension,
                    column: c.into(),
                }));
            }
            let mut all_sent = true;
            for &(dx, dz) in sh.offsets {
                // Within this player's view (the offsets cover the world's).
                if dx.abs().max(dz.abs()) > view {
                    continue;
                }
                let c = ColumnPos {
                    x: center.x + dx,
                    z: center.z + dz,
                };
                if p.sent.contains(&c) {
                    continue;
                }
                all_sent = false;
                let Some(bytes) = sh.cache.get(&c) else {
                    // Priority: near the player and ahead of it first.
                    let score = chebyshev(c, center).min(chebyshev(c, ahead) + 1);
                    let e = needs.entry(c).or_insert(score);
                    *e = (*e).min(score);
                    continue;
                };
                // A column edited this tick is sent next tick, once the node
                // has re-encoded it (its changes went only to holders).
                if edited.contains(&c) || p.in_flight >= MAX_STREAMS {
                    continue;
                }
                if p.out
                    .send(ToConn::Column {
                        pos: c,
                        bytes: Arc::clone(bytes),
                        priority: -chebyshev(c, center),
                    })
                    .is_ok()
                {
                    p.sent.insert(c);
                    p.in_flight += 1;
                }
            }
            if all_sent {
                p.complete_at = Some(center);
            }
        }
        let mut needs: Vec<(i32, ColumnPos)> = needs.into_iter().map(|(c, s)| (s, c)).collect();
        needs.sort_by_key(|&(s, c)| (s, c.x, c.z));
        self.out.needs = needs;
    }

    /// Sends every spawned player this tick's datagram: their reconciliation
    /// data and the deltas of the other players in view — this region's as
    /// they are now, other regions' from the previous tick's snapshot.
    fn replicate(&mut self, ids: &[Entity], sh: &Shared<'_>) {
        let radius = f64::from(sh.view * 16);
        let mut everyone: Vec<(NetId, DVec3, EntityState)> = ids
            .iter()
            .filter_map(|&e| self.ecs.get::<Player>(e))
            .filter(|p| p.spawned)
            .map(|p| {
                let s = PlayerSnapshot::of(p, self.id);
                (s.net_id, s.pos, s.state)
            })
            .collect();
        everyone.extend(self.walkers().map(|w| {
            let s = PlayerSnapshot::of_walker(w, self.id);
            (s.net_id, s.pos, s.state)
        }));
        let own: HashSet<NetId> = everyone.iter().map(|(id, _, _)| *id).collect();
        everyone.extend(
            sh.players
                .iter()
                .filter(|s| s.region != self.id && !own.contains(&s.net_id))
                .map(|s| (s.net_id, s.pos, s.state)),
        );
        for &e in ids {
            let Some(mut p) = self.ecs.get_mut::<Player>(e) else {
                continue;
            };
            if !p.spawned {
                continue;
            }
            let me = p.body.pos;
            let own = p.net_id;
            let candidates = everyone
                .iter()
                .filter(|(id, _, _)| *id != own)
                .filter_map(|&(id, pos, state)| {
                    let (dx, dz) = (pos.x - me.x, pos.z - me.z);
                    let h = (dx * dx + dz * dz).sqrt();
                    (h <= radius).then_some(Candidate {
                        id,
                        state,
                        distance: (pos - me).length(),
                    })
                })
                .collect();
            let origin = BlockXyz {
                x: me.x.floor() as i32,
                y: me.y.floor() as i32,
                z: me.z.floor() as i32,
            };
            let p = &mut *p;
            let mut d =
                p.replicator
                    .build(sh.snapshot, origin, p.last_tick, p.correction, candidates);
            d.dimension = sh.dimension;
            d.grids = grid_poses(sh, &p.grids_known, me);
            if let Ok(bytes) = d.encode() {
                let _ = p.out.send(ToConn::Datagram(bytes));
            }
        }
    }
}

/// Ticks between the poses of a grid that lies still.
const STILL_POSE_TICKS: u64 = 20;

/// The poses for one datagram: the grids this client holds, the moving ones
/// every tick (nearest first), the still ones once a second.
fn grid_poses(
    sh: &Shared<'_>,
    known: &BTreeMap<u64, u64>,
    me: DVec3,
) -> Vec<protocol::GridPoseUpdate> {
    if known.is_empty() {
        return Vec::new();
    }
    let origin = me.floor();
    let mut near: Vec<&GridSnapshot> = sh
        .grids
        .iter()
        .filter(|g| known.contains_key(&g.id))
        .filter(|g| !g.still || sh.tick % STILL_POSE_TICKS == 0)
        .collect();
    near.sort_by(|a, b| {
        (a.center - me)
            .length_squared()
            .total_cmp(&(b.center - me).length_squared())
    });
    near.truncate(protocol::MAX_GRID_POSES);
    let q = |v: f32| (v.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
    near.iter()
        .map(|g| protocol::GridPoseUpdate {
            id: g.id,
            pos: (g.position - origin).as_vec3().to_array(),
            rotation: g.rotation.to_array().map(q),
        })
        .collect()
}

/// Steps a rider against its grid. Returns `false` for a player who rides
/// nothing (or whose grid is gone: it then steps in the world).
#[cfg(feature = "moving_grids")]
fn ride_step(
    p: &mut Player,
    input: &sim::physics::PlayerInput,
    sh: &Shared<'_>,
    grids: Option<&sim::grids::GridWorld>,
) -> bool {
    use sim::grids::ride;
    let Some(mut r) = p.ride else {
        return false;
    };
    let Some(grid) = grids.and_then(|g| g.grid(sim::grids::GridId(r.grid))) else {
        p.ride = None;
        return false;
    };
    let blocks = ride::GridBlocks {
        grid,
        registry: sh.registry,
    };
    step(&mut r.body, input, sh.physics, &blocks);
    if ride::still_aboard(grid, sh.registry, &r.body, sh.physics.width) {
        p.body = sim::physics::PlayerBody {
            pos: ride::to_world(&grid.pose, r.body.pos),
            ..r.body
        };
        p.ride = Some(r);
    } else {
        p.body = ride::leave(grid, &r.body, f64::from(crate::game::TICK_RATE));
        p.ride = None;
    }
    true
}

/// Puts a player whose step brought it onto a deck aboard that grid. The
/// path is sampled, so a fast fall does not pass through the deck.
#[cfg(feature = "moving_grids")]
fn try_board(p: &mut Player, from: DVec3, sh: &Shared<'_>, grids: Option<&sim::grids::GridWorld>) {
    let Some(grids) = grids.filter(|g| !g.is_empty()) else {
        return;
    };
    let path = p.body.pos - from;
    let samples = (path.length() / 0.25).ceil().clamp(1.0, 32.0) as u32;
    for id in grids.ids() {
        let Some(grid) = grids.grid(id) else { continue };
        for k in 1..=samples {
            let at = sim::physics::PlayerBody {
                pos: from + path * (f64::from(k) / f64::from(samples)),
                ..p.body
            };
            let Some(body) = sim::grids::ride::board(
                grid,
                sh.registry,
                &at,
                sh.physics.width,
                f64::from(crate::game::TICK_RATE),
            ) else {
                continue;
            };
            p.body = sim::physics::PlayerBody {
                pos: sim::grids::ride::to_world(&grid.pose, body.pos),
                ..body
            };
            p.ride = Some(Ride { grid: id.0, body });
            return;
        }
    }
}

/// How far the rider's grid is turned: added to its grid-relative yaw.
#[cfg(feature = "moving_grids")]
fn ride_yaw(p: &Player, grids: Option<&sim::grids::GridWorld>) -> f64 {
    p.ride
        .and_then(|r| grids?.grid(sim::grids::GridId(r.grid)))
        .map_or(0.0, |g| sim::grids::ride::grid_yaw(&g.pose))
}

/// The block holding a feet position.
fn feet_cell(p: DVec3) -> BlockPos {
    BlockPos {
        x: p.x.floor() as i32,
        y: p.y.floor() as i32,
        z: p.z.floor() as i32,
    }
}

/// Columns within `radius` of `center`, nearest first (Euclidean order,
/// ties by position), the order in which they are loaded and streamed.
#[must_use]
pub fn columns_by_distance(center: ColumnPos, radius: i32) -> Vec<ColumnPos> {
    let mut v: Vec<(i32, ColumnPos)> = Vec::with_capacity(((2 * radius + 1) as usize).pow(2));
    for dx in -radius..=radius {
        for dz in -radius..=radius {
            v.push((
                dx * dx + dz * dz,
                ColumnPos {
                    x: center.x + dx,
                    z: center.z + dz,
                },
            ));
        }
    }
    v.sort_by_key(|&(d, c)| (d, c.x, c.z));
    v.into_iter().map(|(_, c)| c).collect()
}

/// Chebyshev distance between columns.
#[must_use]
pub fn chebyshev(a: ColumnPos, b: ColumnPos) -> i32 {
    (a.x - b.x).abs().max((a.z - b.z).abs())
}
