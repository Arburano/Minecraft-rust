//! The node: the world thread that owns all regions (T2-06, ADR-0008,
//! `server-regions.md`, `engine-core.md` tick phases).
//!
//! Each tick at 20 TPS:
//! 1. **PreTick** (sequential): messages from connections are routed to the
//!    owning region (intents, edits, stream acks); joins and leaves; loaded
//!    and generated columns enter the node's column cache and, inside a
//!    region's territory, that region's live map.
//! 2. **PostTick of the previous tick / restructure** (sequential): the
//!    partition is recomputed ([`crate::partition`]): players whose areas
//!    touch share a region, others split off. Players (ECS entities) and live
//!    columns move to their region; columns no territory covers are released
//!    (saved if edited). A region is never restructured while it ticks.
//! 3. **Simulate** (regions in parallel on the region pool): each region
//!    moves its players, applies edits, streams columns and replicates. It
//!    reads only its own state and the node's immutable shared state.
//! 4. **Exchange** (sequential): block changes go to players of other regions
//!    that hold the column, edited columns are re-encoded into the cache,
//!    column requests go to storage and generation, and the player snapshot
//!    for the next tick is taken.
//!
//! Territories: a player's area is the columns within the simulation radius
//! plus a 1-column buffer; regions never border each other directly. The
//! columns between the simulation radius and the view radius are kept only
//! encoded in the node's cache (the "LRU of compressed columns for sending").

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use engine_core::jobs::{CancelToken, JobPool, Priority};
use glam::DVec3;
use protocol::{BlockChange, Intent, KickReason, MAX_BLOCK_CHANGES, NetId, ServerEvent};
use rayon::prelude::*;
use sim::inventory::{GameMode, Inventory};
use sim::physics::{PhysicsConfig, PlayerBody};
use tokio::sync::mpsc::UnboundedSender;
use world::coords::BlockPos;
use world::storage::ColumnRecord;
use world::{Column, ColumnPos, Registry, WorldBounds};
use worldgen::{GenContext, Pipeline};

use crate::columns::{decode, encode, record};
use crate::entities::{Walker, astar};
use crate::mods::{
    Mail, ModRuntime, ModStore, dimension_file, load_records, player_file, save_records,
};
use crate::partition::{Member, RegionId, partition};
use crate::players;
use crate::region::{EditRequest, Player, PlayerSnapshot, Region, Shared, chebyshev};
use crate::replication::Replicator;
use crate::storage::{Reply, Request, Storage};
#[cfg(feature = "moving_grids")]
use modhost::GridEvent;
use modhost::{Effect, Event, ModData, Record};

/// Simulation rate.
pub const TICK_RATE: u8 = 20;
/// Column streams in flight per player (`networking-protocol.md`; 32, see T2-02).
pub const MAX_STREAMS: usize = 32;
/// Columns are forgotten (client) and dropped from the cache (server)
/// beyond the view distance plus this margin, so a player walking back and
/// forth on a border does not make them flicker.
pub const UNLOAD_MARGIN: i32 = 2;
/// Column loads and generation jobs in flight at most.
const MAX_PENDING: usize = 128;
/// Cached columns decoded into a region's live map per tick at most.
const MAX_DECODES_PER_TICK: usize = 64;
/// Seconds between autosaves.
const AUTOSAVE_SECONDS: u64 = 30;
/// Where a new player appears (x, z); the height comes from the terrain.
const WORLD_SPAWN: [f64; 2] = [8.5, 8.5];
/// Columns around the world spawn stay live even with nobody online, so a
/// new player spawns without waiting for generation.
const SPAWN_KEEP: i32 = 2;
/// The partition key of the spawn anchor.
const ANCHOR: &str = "";

/// Ahead columns in flight at most (storage and generation together). An
/// ahead column passes two tick boundaries before its place is free (the
/// storage's answer, the finished generation), so this many are generated
/// per 100 ms at most: with 8 the rings of a view of 12 (116,000 columns)
/// took 81 columns/s on the owner's laptop, 24 minutes.
const AHEAD_IN_FLIGHT: usize = 64;

/// Columns generated ahead for the voxel LOD (T1-59).
#[derive(Default)]
struct Ahead {
    /// Radius in columns around each centre (0: off).
    radius: i32,
    /// Columns still to ask for, in order (the footprint being filled,
    /// and refilled footprints in front).
    queue: std::collections::VecDeque<ColumnPos>,
    /// Footprints still to fill, nearest to their centre first, with the
    /// centre (column order inside the footprint).
    footprints: std::collections::VecDeque<((i32, i32), ColumnPos)>,
    /// Footprints ever put in `footprints`: each is filled once.
    listed: HashSet<(i32, i32)>,
    /// Footprints that were ring centres (the spawn's and each player's).
    centres: HashSet<(i32, i32)>,
    /// Asked for ahead, not arrived.
    pending: HashSet<ColumnPos>,
    /// Arrived at least once (play or ahead): not asked for again.
    seen: HashSet<ColumnPos>,
    /// Level-4 footprints whose columns were queued again after an edit
    /// (saved voxel LOD sections, columns not all arrived since start).
    refilled: HashSet<(i32, i32)>,
}

impl Ahead {
    /// Puts the rings around `center` in front of the footprints still to
    /// fill, once per footprint `center` stands in; footprints already
    /// listed keep their place.
    fn centre(&mut self, center: ColumnPos) {
        let f = |c: i32| c.div_euclid(crate::voxel_lod::FOOTPRINT_COLUMNS);
        if self.radius == 0 || !self.centres.insert((f(center.x), f(center.z))) {
            return;
        }
        let new: Vec<(i32, i32)> = crate::voxel_lod::ahead_footprints(center, self.radius)
            .into_iter()
            .filter(|fp| self.listed.insert(*fp))
            .collect();
        for fp in new.into_iter().rev() {
            self.footprints.push_front((fp, center));
        }
    }
}

fn spawn_column() -> ColumnPos {
    ColumnPos {
        x: (WORLD_SPAWN[0] / 16.0).floor() as i32,
        z: (WORLD_SPAWN[1] / 16.0).floor() as i32,
    }
}

/// A message from a connection to the world thread.
pub enum ToWorld {
    /// The mods' time per region, for the operator (T3-03).
    ModProfile(crossbeam_channel::Sender<Vec<String>>),
    /// Compile the mods again: one, or all.
    ReloadMods(Option<String>),
    /// The player's client asked for far-LOD data: it is told from now on
    /// when that data changes (T2-12).
    WantsLod {
        /// The player.
        id: String,
        /// Voxel LOD sections (T1-59); otherwise far-LOD tiles (T1-43).
        voxel: bool,
    },
    /// A player passed the handshake.
    Join {
        /// Stable player ID (hex, also the save-file name).
        id: String,
        /// Display name.
        name: String,
        /// Messages to this player's connection.
        out: UnboundedSender<ToConn>,
    },
    /// Intents from an input datagram.
    Intents {
        /// The player.
        id: String,
        /// Newest last.
        intents: Vec<Intent>,
        /// The newest entity snapshot the client reconstructed.
        ack_snapshot: u32,
    },
    /// A column stream finished (`ok`) or failed (resend it).
    Delivered {
        /// The player.
        id: String,
        /// The column.
        pos: ColumnPos,
        /// Whether the stream was sent completely.
        ok: bool,
    },
    /// A block edit (predicted on the client).
    Edit {
        /// The player.
        id: String,
        /// The client's sequence number, echoed in the ack.
        seq: u32,
        /// The cell.
        pos: BlockPos,
        /// What to do.
        edit: Edit,
        /// `false` if the connection's rate limit refused it.
        allowed: bool,
        /// The dimension the client made it in (T4-02).
        dimension: u8,
    },
    /// The connection ended.
    Leave {
        /// The player.
        id: String,
    },
    /// Move a player to another dimension (T4-02; mods and the
    /// `/dimension` command of offline servers). Handled by the node.
    Travel {
        /// The player.
        id: String,
        /// The target dimension's id.
        dimension: String,
        /// Where to arrive; `None`: the same x and z, high above the ground.
        pos: Option<[f64; 3]>,
    },
    /// An instance request (T4-09); handled by the node, answered on its
    /// reply channel.
    Instance(crate::instances::InstanceCommand),
    /// The player's client asked for this streamed radius in columns
    /// (`ClientEvent::ViewDistance`, T1-30).
    ViewDistance {
        /// The player.
        id: String,
        /// Requested radius in columns (kept within the world's view).
        columns: i32,
    },
    /// The player asks for another game mode (T1-58).
    SetGameMode {
        /// The player.
        id: String,
        /// The mode.
        mode: sim::inventory::GameMode,
    },
    /// A chat line from a player (commands of offline servers).
    Chat {
        /// The player.
        id: String,
        /// The text.
        text: String,
    },
}

/// A block edit request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Break the block (set air).
    Dig,
    /// Place this state (server numbering) from this hotbar slot.
    Place(u16, u8),
    /// An inventory change (T1-58; `pos` is unused).
    Inventory(protocol::InventoryAction),
}

/// A message from the world thread to one connection.
pub enum ToConn {
    /// Player control starts here.
    Spawn(protocol::Spawn),
    /// Send a column on its own stream.
    Column {
        /// The column.
        pos: ColumnPos,
        /// The encoded `ChunkStream` message, shared between players.
        bytes: Arc<[u8]>,
        /// QUIC stream priority (higher is sent first).
        priority: i32,
    },
    /// An event on the events stream (column unloads, block changes, acks).
    Event(ServerEvent),
    /// An encoded `EntityDatagram` (sent as a QUIC datagram).
    Datagram(Vec<u8>),
    /// End the session.
    Kick(KickReason, String),
}

/// What the world thread needs to start.
pub struct WorldSetup {
    /// Block registry.
    pub registry: Arc<Registry>,
    /// Generator context.
    pub context: Arc<GenContext>,
    /// Movement profile.
    pub physics: PhysicsConfig,
    /// The world folder (player files).
    pub dir: PathBuf,
    /// Column radius streamed to each player.
    pub view_distance: i32,
    /// Column radius simulated around each player (≤ view distance).
    pub sim_distance: i32,
    /// Generation worker threads.
    pub threads: usize,
    /// Region tick threads.
    pub region_threads: usize,
    /// Per-region entity limits (T2-10).
    pub entity_limits: crate::entities::EntityLimits,
    /// The optional subsystems of the build's capabilities (ADR-0018).
    pub subsystems: crate::capabilities::Subsystems,
    /// This world's dimension: its index (tagged on what is sent) and id
    /// (saved in player files) (T4-02).
    pub dimension: (u8, String),
}

/// A column with its encoded message.
type Loaded = (Column, Arc<[u8]>);

enum Job {
    Generated(ColumnPos, Option<(Column, Arc<[u8]>)>),
    /// A cached column decoded to become live again.
    Decoded(ColumnPos, Option<Column>),
    /// A path for an entity (T2-07).
    Path(NetId, Option<Vec<BlockPos>>),
}

/// Tick timing of the last tick (metrics, the T2-06 benchmark).
#[derive(Clone, Copy, Debug, Default)]
pub struct TickTimes {
    /// The whole tick.
    pub total: Duration,
    /// `PreTick`: messages and arriving columns.
    pub pre: Duration,
    /// The restructure (partition, moves).
    pub restructure: Duration,
    /// `Exchange`.
    pub exchange: Duration,
    /// The parallel `Simulate` phase.
    pub simulate: Duration,
    /// The slowest region's own tick.
    pub slowest_region: Duration,
    /// Regions.
    pub regions: usize,
}

/// The command offline servers accept in chat to drop test ships above the
/// player: development and tests; gameplay grids come from mods.
pub const GRID_COMMAND: &str = "/grids";
/// Ships one command drops at most.
const MAX_COMMAND_GRIDS: u32 = 50;

/// The world thread's state.
pub struct World {
    registry: Arc<Registry>,
    context: Arc<GenContext>,
    pipeline: Arc<Pipeline>,
    jobs: JobPool,
    pool: rayon::ThreadPool,
    physics: PhysicsConfig,
    swim: Vec<world::BlockStateId>,
    storage: Storage,
    dir: PathBuf,
    view: i32,
    sim: i32,
    bounds: WorldBounds,
    /// Encoded messages of every loaded column (live or not).
    cache: HashMap<ColumnPos, Arc<[u8]>>,
    pending: HashSet<ColumnPos>,
    regions: Vec<Region>,
    /// Which region each player is in.
    owner: HashMap<String, RegionId>,
    anchor_region: RegionId,
    snapshot_players: Vec<PlayerSnapshot>,
    /// Grid poses at the end of the previous tick.
    snapshot_grids: Vec<crate::region::GridSnapshot>,
    next_region_id: u64,
    next_net_id: u64,
    snapshot: u32,
    corrections: u64,
    zone_refusals: u64,
    edit_count: u64,
    times: TickTimes,
    ticks: u64,
    /// View offsets, nearest first.
    offsets: Vec<(i32, i32)>,
    /// Territory: column → (owning region, how many member areas cover it).
    coverage: HashMap<ColumnPos, (RegionId, u32)>,
    /// The members the last restructure saw, with their regions.
    last_members: Vec<(String, ColumnPos, RegionId)>,
    /// Territory columns that are not live yet (decoded from the cache a
    /// few per tick, or requested).
    to_fill: Vec<ColumnPos>,
    /// Cached columns being decoded on the job pool.
    decoding: HashSet<ColumnPos>,
    /// Which region each simulated entity is in.
    walker_owner: HashMap<NetId, RegionId>,
    /// Entities outside every territory: stored, not simulated.
    dormant: BTreeMap<NetId, Walker>,
    entity_stats: EntityStats,
    log: Option<Arc<crate::metrics::TickLog>>,
    held: u64,
    walker_limit: usize,
    over_limit: usize,
    subsystems: crate::capabilities::Subsystems,
    /// The zone index of the `zones` capability; `None` without it.
    zones: Option<Arc<world::zones::ZoneIndex>>,
    /// Dimension index and id (T4-02).
    dimension: (u8, String),
    /// Moving grids outside the regions, and their owners (capability
    /// `moving_grids`, T4-03); `None` unless [`World::enable_grids`] ran.
    #[cfg(feature = "moving_grids")]
    grids: Option<crate::grids::NodeGrids>,
    /// Block changes made outside the regions' ticks (grid assembly and
    /// disassembly), sent at the next exchange.
    native_changes: Vec<(RegionId, ColumnPos, BlockChange)>,
    /// Whether players may use [`GRID_COMMAND`] (offline servers).
    test_commands: bool,
    /// The far-LOD service that learns the surfaces of edited columns
    /// (T1-43); `None` until [`World::set_lod`].
    lod: Option<Arc<crate::lod::LodService>>,
    /// The voxel LOD pyramids (T1-59): fed every arrived and edited column;
    /// `None` until [`World::set_voxel_lod`].
    voxel_lod: Option<Arc<crate::voxel_lod::VoxelLodService>>,
    /// Columns generated ahead for the voxel LOD rings (ADR-0023 decision
    /// 6); empty until [`World::set_voxel_lod_ahead`].
    ahead: Ahead,
    /// LOD tiles dirtied by edits since they were last announced.
    lod_dirty: HashSet<protocol::LodTileXz>,
    /// Edited surfaces changed since the last save.
    lod_unsaved: bool,
    /// Game mode rules (T1-58).
    modes: GameModeRules,
    /// The mods of the build, shared by the node's worlds (T3-03).
    mods: Option<Arc<ModRuntime>>,
    /// Events and messages sent this tick, delivered next tick to the region
    /// that then owns their column.
    mail: Vec<(ColumnPos, Mail)>,
    /// Component values whose column or entity no region holds now.
    mod_dormant: ModData,
    /// Territories or entities moved: component values follow them.
    mod_layout_changed: bool,
    /// Whether component values are kept on disk (not for instances).
    mod_persist: bool,
}

/// An operator command about mods. Chat takes it on offline servers only; the
/// console of the server binary always does.
// OPEN-QUESTION: 32
enum ModCommand {
    Profile,
    Reload(Option<String>),
}

/// `/name rest` as `(name, rest)`.
fn split_command(text: &str) -> Option<(&str, &str)> {
    let line = text.strip_prefix('/')?;
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    (!name.is_empty()).then(|| (name, args.trim()))
}

/// Parses `/profile mods` and `/mods reload [id]`.
fn mod_command(text: &str) -> Option<ModCommand> {
    let mut words = text.split_whitespace();
    match (words.next()?, words.next()?) {
        ("/profile", "mods") => Some(ModCommand::Profile),
        ("/mods", "reload") => Some(ModCommand::Reload(words.next().map(str::to_owned))),
        _ => None,
    }
}

/// Game mode rules of a world (T1-58).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameModeRules {
    /// The mode of a player without a saved one.
    pub default: GameMode,
    /// Whether players may switch modes themselves (the F4 switcher).
    // OPEN-QUESTION: 26
    pub allow_switch: bool,
}

impl Default for GameModeRules {
    /// Creative with switching: what every server did before T1-58 (fly,
    /// place any block), so existing worlds, bots and tests keep working.
    fn default() -> Self {
        Self {
            default: GameMode::Creative,
            allow_switch: true,
        }
    }
}

/// Ticks between two announcements of far-LOD tiles edits changed (1 s).
const LOD_CHANGED_TICKS: u64 = TICK_RATE as u64;

/// A player's saved state in dimension `dim` (T4-02).
fn saved_in(p: &Player, dim: &str, registry: &Registry) -> players::SavedPlayer {
    let mut s = p.saved(registry);
    // In an instance the player is saved where it will return to: the
    // instance does not outlive the server.
    let dim = match &p.return_to {
        Some((from, pos)) => {
            s.pos = *pos;
            from.as_str()
        }
        None => dim,
    };
    if dim != world::dimension::OVERWORLD {
        s.dimension = Some(dim.to_owned());
    }
    s
}

/// Entity simulation counters since the last [`World::entity_stats`].
#[derive(Clone, Debug, Default)]
pub struct EntityStats {
    /// Simulated entities now.
    pub live: usize,
    /// Stored entities outside every territory.
    pub dormant: usize,
    /// Path requests waiting for their job now.
    pub in_flight: usize,
    /// Physics steps of entities.
    pub simulated: u64,
    /// AI decisions.
    pub decisions: u64,
    /// Path requests made.
    pub requested: u64,
    /// Path jobs finished.
    pub paths_done: u64,
    /// The most new requests one region made in one tick.
    pub max_requests_per_region: usize,
    /// Ticks from request to path, per finished request.
    pub latency_ticks: Vec<u64>,
    /// Entities inside a territory kept stored because their region is at
    /// its limit (last tick).
    pub over_limit: usize,
}

impl World {
    /// Creates the world state (the caller runs [`World::run`] on its thread).
    pub fn new(setup: WorldSetup, storage: Storage) -> Result<Self, String> {
        let jobs =
            JobPool::with_low_priority_workers(setup.threads.max(1)).map_err(|e| e.to_string())?;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(setup.region_threads.max(1))
            .thread_name(|i| format!("region-{i}"))
            .build()
            .map_err(|e| e.to_string())?;
        let swim = setup
            .physics
            .swim_ids(&setup.registry)
            .map_err(|e| e.to_string())?;
        let bounds = setup.context.bounds;
        let mut mod_dormant = ModData::default();
        for record in load_records(&dimension_file(&setup.dir, &setup.dimension.1)) {
            mod_dormant.insert(record);
        }
        let anchor = Region::new(RegionId(1), Arc::clone(&setup.registry), bounds);
        Ok(Self {
            registry: setup.registry,
            context: setup.context,
            pipeline: Arc::new(Pipeline::overworld()),
            jobs,
            pool,
            physics: setup.physics,
            swim,
            storage,
            dir: setup.dir,
            view: setup.view_distance,
            sim: setup.sim_distance.clamp(2, setup.view_distance.max(2)),
            bounds,
            cache: HashMap::new(),
            pending: HashSet::new(),
            regions: vec![anchor],
            owner: HashMap::new(),
            anchor_region: RegionId(1),
            snapshot_players: Vec::new(),
            snapshot_grids: Vec::new(),
            next_region_id: 2,
            next_net_id: 1,
            snapshot: 0,
            corrections: 0,
            zone_refusals: 0,
            edit_count: 0,
            times: TickTimes::default(),
            ticks: 0,
            offsets: crate::region::columns_by_distance(
                ColumnPos { x: 0, z: 0 },
                setup.view_distance,
            )
            .into_iter()
            .map(|c| (c.x, c.z))
            .collect(),
            coverage: HashMap::new(),
            last_members: Vec::new(),
            to_fill: Vec::new(),
            decoding: HashSet::new(),
            walker_owner: HashMap::new(),
            dormant: BTreeMap::new(),
            entity_stats: EntityStats::default(),
            log: None,
            held: 0,
            walker_limit: setup.entity_limits.of(crate::entities::WALKER_NAME),
            over_limit: 0,
            zones: setup.subsystems.zones(),
            subsystems: setup.subsystems,
            dimension: setup.dimension,
            #[cfg(feature = "moving_grids")]
            grids: None,
            native_changes: Vec::new(),
            test_commands: false,
            lod: None,
            voxel_lod: None,
            ahead: Ahead::default(),
            mods: None,
            mail: Vec::new(),
            mod_dormant,
            mod_layout_changed: true,
            mod_persist: true,
            lod_dirty: HashSet::new(),
            lod_unsaved: false,
            modes: GameModeRules::default(),
        })
    }

    /// Lets players use [`GRID_COMMAND`] (offline servers only).
    pub fn set_test_commands(&mut self, on: bool) {
        self.test_commands = on;
    }

    /// Runs the build's mods in this world's region ticks (T3-03).
    pub fn set_mods(&mut self, mods: Arc<ModRuntime>) {
        self.mods = Some(mods);
    }

    /// Drops the component values of this world at stop instead of saving
    /// them (instances do not outlive their server).
    pub(crate) fn forget_mod_data(&mut self) {
        self.mod_persist = false;
        self.mod_dormant = ModData::default();
    }

    /// Between ticks: reloads requested of the mods.
    pub(crate) fn poll_mods(&self) {
        if let Some(mods) = &self.mods {
            mods.poll();
        }
    }

    /// The component value of `component` of mod `mod_id` on `entity`,
    /// wherever it is (tests and tools).
    #[doc(hidden)]
    #[must_use]
    pub fn mod_value(&self, mod_id: &str, component: &str, entity: u64) -> Option<Vec<u8>> {
        self.regions
            .iter()
            .filter_map(|r| r.ecs.get_resource::<ModStore>())
            .map(|s| &s.0)
            .chain([&self.mod_dormant])
            .find_map(|d| d.get(mod_id, component, entity))
            .map(<[u8]>::to_vec)
    }

    /// The value of a mod component attached to a block (tests and tools).
    #[must_use]
    pub fn mod_block_value(&self, mod_id: &str, component: &str, pos: BlockPos) -> Option<Vec<u8>> {
        let pos = [pos.x, pos.y, pos.z];
        self.regions
            .iter()
            .filter_map(|r| r.ecs.get_resource::<ModStore>())
            .map(|s| &s.0)
            .chain([&self.mod_dormant])
            .find_map(|d| d.block(mod_id, component, pos))
            .map(<[u8]>::to_vec)
    }

    /// [`Self::mod_value`] in the region that owns `column` (tests).
    #[doc(hidden)]
    #[must_use]
    pub fn mod_value_in(
        &self,
        column: ColumnPos,
        mod_id: &str,
        component: &str,
        entity: u64,
    ) -> Option<Vec<u8>> {
        let owner = self.coverage.get(&column)?.0;
        let region = self.regions.iter().find(|r| r.id == owner)?;
        let store = region.ecs.get_resource::<ModStore>()?;
        store.0.get(mod_id, component, entity).map(<[u8]>::to_vec)
    }

    /// One line per mod and region: calls, the average and largest time per
    /// tick since the region was created, failures and the soft budget.
    #[must_use]
    pub fn mod_profile(&self) -> Vec<String> {
        let Some(mods) = &self.mods else {
            return vec!["no mods with server code".to_owned()];
        };
        let mut lines = Vec::new();
        for (index, id) in mods.ids().iter().enumerate() {
            let (disabled, failures, over) = mods.health(index);
            lines.push(format!(
                "{id} [{}]: {failures} failed hooks, {over} region ticks over budget{}",
                self.dimension.1,
                if disabled { ", DISABLED" } else { "" }
            ));
            for r in &self.regions {
                let Some(s) = r.mods.stats.get(index).filter(|s| s.ticks > 0) else {
                    continue;
                };
                let mean = s.total.as_secs_f64() * 1e6 / s.ticks as f64;
                lines.push(format!(
                    "  region {}: {} calls in {} ticks, mean {mean:.1} us/tick, max {:.1} us",
                    r.id.0,
                    s.calls,
                    s.ticks,
                    s.max_tick.as_secs_f64() * 1e6
                ));
            }
        }
        lines
    }

    /// Sets the game mode rules (T1-58; default: [`GameModeRules::default`]).
    pub fn set_game_modes(&mut self, rules: GameModeRules) {
        self.modes = rules;
    }

    /// A player's game mode and inventory (tests).
    #[doc(hidden)]
    #[must_use]
    pub fn player_items(&self, id: &str) -> Option<(GameMode, Inventory)> {
        let rid = *self.owner.get(id)?;
        let r = self.regions.iter().find(|r| r.id == rid)?;
        r.player(id).map(|p| (p.mode, p.inventory.clone()))
    }

    /// Hands every column that arrives or is edited to the voxel LOD
    /// pyramids from now on (T1-59, ADR-0023).
    pub fn set_voxel_lod(&mut self, voxel_lod: Arc<crate::voxel_lod::VoxelLodService>) {
        self.voxel_lod = Some(voxel_lod);
    }

    /// Generates the columns within `radius` columns of the spawn ahead of
    /// need, for the voxel LOD rings (T1-59, ADR-0023 decision 6): whole
    /// level-4 footprints nearest first, at background priority and only
    /// while no column a player needs is pending. They go to the voxel LOD
    /// and to disk, not into the regions or the column cache.
    /// Players get rings of their own as they reach new footprints
    /// (nearest the newest centre first).
    pub fn set_voxel_lod_ahead(&mut self, radius: i32) {
        self.set_voxel_lod_ahead_around_players(radius);
        self.centre_ahead(spawn_column());
    }

    /// [`World::set_voxel_lod_ahead`] without the rings around the spawn:
    /// only the players in this world get rings, so an empty dimension
    /// generates nothing. For the dimensions players reach by travel or by
    /// returning: they arrive where they were or above the same x and z,
    /// never at the spawn. Rings around every spawn would be a second
    /// generated area the size of the overworld's (ADR-0023 decision 6:
    /// about 116,000 columns at 16 · view distance) that nobody sees, on a
    /// job pool whose threads have the same OS priority as play in the
    /// other worlds.
    pub fn set_voxel_lod_ahead_around_players(&mut self, radius: i32) {
        self.ahead = Ahead {
            radius: radius.max(0),
            ..Ahead::default()
        };
    }

    /// Puts the rings around `center` in front of the footprints still to
    /// fill, once per footprint it stands in.
    fn centre_ahead(&mut self, center: ColumnPos) {
        self.ahead.centre(center);
    }

    /// Gives every player rings of their own (ADR-0023 decision 6:
    /// players far apart extend the generated area around each of them).
    fn centre_ahead_on_players(&mut self) {
        if self.ahead.radius == 0 {
            return;
        }
        let f = |c: i32| c.div_euclid(crate::voxel_lod::FOOTPRINT_COLUMNS);
        // Only players in a footprint that was not a centre yet: no
        // allocation on an ordinary tick.
        let new: Vec<ColumnPos> = self
            .regions
            .iter()
            .flat_map(|r| {
                r.player_ids()
                    .filter_map(|id| r.player(id))
                    .map(|p| p.column())
            })
            .filter(|c| !self.ahead.centres.contains(&(f(c.x), f(c.z))))
            .collect();
        for c in new {
            self.centre_ahead(c);
        }
    }

    /// After a restart the voxel LOD pyramid is empty, so an edit in a
    /// footprint with saved sections would not reach them until every
    /// column under it arrives again (T1-59 step 4c): queue those columns
    /// first among the ahead columns (storage, background priority).
    fn refill_voxel_lod(&mut self, edited: impl Iterator<Item = ColumnPos>) {
        let Some(v) = &self.voxel_lod else {
            return;
        };
        let f = |c: i32| c.div_euclid(crate::voxel_lod::FOOTPRINT_COLUMNS);
        for c in edited {
            let fp = (f(c.x), f(c.z));
            if self.ahead.refilled.contains(&fp) || !v.saved(self.dimension.0, fp) {
                continue;
            }
            self.ahead.refilled.insert(fp);
            let missing: Vec<ColumnPos> = crate::voxel_lod::footprint_columns(fp, c)
                .into_iter()
                .filter(|p| !self.ahead.seen.contains(p))
                .collect();
            for p in missing.into_iter().rev() {
                self.ahead.queue.push_front(p);
            }
        }
    }

    /// Sends the next ahead columns to storage, while no play column waits.
    fn request_ahead(&mut self) {
        if self.voxel_lod.is_none() || !self.pending.is_empty() {
            return;
        }
        let limit = AHEAD_IN_FLIGHT;
        while self.ahead.pending.len() < limit {
            if self.ahead.queue.is_empty() {
                let Some((fp, center)) = self.ahead.footprints.pop_front() else {
                    break;
                };
                self.ahead
                    .queue
                    .extend(crate::voxel_lod::footprint_columns(fp, center));
            }
            let Some(c) = self.ahead.queue.pop_front() else {
                break;
            };
            if self.ahead.seen.contains(&c)
                || self.ahead.pending.contains(&c)
                || self.cache.contains_key(&c)
            {
                continue;
            }
            self.ahead.pending.insert(c);
            let _ = self.storage.tx.send(Request::Load(c));
        }
    }

    /// Hands the surfaces of edited columns to `lod` from now on, so far
    /// tiles show edits (T1-43).
    pub fn set_lod(&mut self, lod: Arc<crate::lod::LodService>) {
        if let Err(e) = lod.load_edits(self.dimension.0, &self.lod_store()) {
            eprintln!("server: reading LOD surfaces: {e}");
        }
        self.lod = Some(lod);
    }

    /// The file of this dimension's edited LOD surfaces (T1-43).
    fn lod_store(&self) -> PathBuf {
        self.dir
            .join("lod")
            .join(format!("{}.surfaces", self.dimension.1))
    }

    /// Writes the edited LOD surfaces when edits changed them.
    fn save_lod(&mut self) {
        if !std::mem::take(&mut self.lod_unsaved) {
            return;
        }
        if let Some(lod) = &self.lod
            && let Err(e) = lod.save_edits(self.dimension.0, &self.lod_store())
        {
            eprintln!("server: saving LOD surfaces: {e}");
        }
    }

    /// Records every tick into `log` from now on.
    pub fn set_log(&mut self, log: Arc<crate::metrics::TickLog>) {
        self.log = Some(log);
    }

    /// Ticks at 20 TPS until `stop` is set or the connections' sender is
    /// gone, then saves players and edited columns.
    pub fn run(mut self, inbox: Receiver<ToWorld>, stop: Arc<AtomicBool>) {
        let period = Duration::from_secs(1) / u32::from(TICK_RATE);
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if !self.tick(&inbox) {
                break;
            }
            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                // Behind (a slow tick): do not try to catch up with a burst.
                next = now;
            }
        }
        self.shutdown();
    }

    /// Saves everything and kicks the players (the node stops its worlds).
    pub(crate) fn stop(&mut self) {
        self.shutdown();
    }

    /// Sends a message to a player's connection, if the player is here.
    pub(crate) fn send_to(&self, id: &str, msg: ToConn) {
        if let Some(&rid) = self.owner.get(id)
            && let Some(r) = self.regions.iter().find(|r| r.id == rid)
            && let Some(p) = r.player(id)
        {
            let _ = p.out.send(msg);
        }
    }

    /// One tick. Returns `false` once no connection can reach the world.
    pub fn tick(&mut self, inbox: &Receiver<ToWorld>) -> bool {
        let start = Instant::now();
        // PreTick.
        loop {
            match inbox.try_recv() {
                Ok(msg) => self.handle(msg),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return false,
            }
        }
        self.poll_mods();
        self.step(start);
        true
    }

    /// One tick after the messages were handled (the node of several
    /// dimensions routes messages itself, T4-02).
    pub(crate) fn step(&mut self, start: Instant) {
        self.receive_columns();
        let pre = start.elapsed();
        // Restructure between ticks.
        let t = Instant::now();
        self.restructure();
        self.relocate_walkers();
        #[cfg(feature = "moving_grids")]
        self.relocate_grids();
        self.redistribute_mod_data();
        self.deliver_mail();
        let restructure = t.elapsed();
        // Simulate.
        let simulate = Instant::now();
        self.snapshot = self.snapshot.wrapping_add(1).max(1);
        {
            let shared = Shared {
                registry: &self.registry,
                physics: &self.physics,
                swim: &self.swim,
                view: self.view,
                cache: &self.cache,
                snapshot: self.snapshot,
                spawn: WORLD_SPAWN,
                offsets: &self.offsets,
                players: &self.snapshot_players,
                grids: &self.snapshot_grids,
                tick: self.ticks,
                zones: self.zones.as_ref(),
                dimension: self.dimension.0,
                mods: self.mods.as_deref(),
            };
            let regions = &mut self.regions;
            self.pool
                .install(|| regions.par_iter_mut().for_each(|r| r.tick(&shared)));
        }
        // Optional subsystems (ADR-0018): none without capabilities.
        if !self.subsystems.is_empty() {
            self.subsystems.tick(self.ticks);
            // Zone changes take effect from the next tick.
            if self.zones.is_some() {
                self.zones = self.subsystems.zones();
            }
        }
        let simulate = simulate.elapsed();
        // Exchange.
        let t = Instant::now();
        self.exchange();
        let exchange = t.elapsed();
        self.ticks += 1;
        self.times = TickTimes {
            total: start.elapsed(),
            pre,
            restructure,
            exchange,
            simulate,
            slowest_region: self
                .regions
                .iter()
                .map(|r| r.out.time)
                .max()
                .unwrap_or_default(),
            regions: self.regions.len(),
        };
        if let Some(log) = &self.log {
            log.push(
                self.times.total,
                self.owner.len(),
                self.regions.iter().filter(|r| !r.index.is_empty()).count(),
            );
        }
    }

    /// This world's dimension id.
    #[must_use]
    pub fn dimension(&self) -> &str {
        &self.dimension.1
    }

    /// Whether a player is in this world.
    #[must_use]
    pub fn has_player(&self, id: &str) -> bool {
        self.owner.contains_key(id)
    }

    /// Where a player in an instance returns to (T4-09).
    pub(crate) fn return_point(&self, id: &str) -> Option<(String, [f64; 3])> {
        let rid = self.owner.get(id)?;
        let r = self.regions.iter().find(|r| r.id == *rid)?;
        r.player(id)?.return_to.clone()
    }

    /// Takes a player out for a travel: its queued intents are applied
    /// first (as when leaving). `None` if it is not here or not spawned.
    pub(crate) fn take_player(&mut self, id: &str) -> Option<Player> {
        let rid = *self.owner.get(id)?;
        let (physics, swim) = (self.physics.clone(), self.swim.clone());
        let mut p = self.region_mut(rid)?.take_leaving(id, &physics, &swim)?;
        self.owner.remove(id);
        p.mod_data = self.take_player_records(p.net_id);
        if self.mods.is_some() {
            let event = Event::PlayerLeft(p.net_id.0);
            self.mail.push((p.column(), Mail::Event(event)));
        }
        Some(p)
    }

    /// Takes in a player arriving from another dimension at `pos` (`None`:
    /// its x and z, high above this world's ground once it exists). It gets
    /// a new network id here, its stream and replication state start over,
    /// and its client gets a new `Spawn` with this dimension.
    pub(crate) fn insert_traveler(&mut self, mut p: Player, pos: Option<[f64; 3]>) {
        p.net_id = NetId(self.next_net_id);
        self.next_net_id += 1;
        p.replicator = Replicator::default();
        p.correction = None;
        p.sent.clear();
        p.in_flight = 0;
        p.complete_at = None;
        p.view = p.view.min(self.view);
        p.body.vel = DVec3::ZERO;
        match pos {
            Some(pos) => {
                p.body.pos = DVec3::from_array(pos);
                Region::send_spawn(&mut p, self.bounds, self.view, self.dimension.0);
            }
            None => {
                // Flying near the top until the ground is known: the region
                // holds the player until its columns are live.
                p.body.pos.y = f64::from(self.bounds.max_y() - 32);
                p.body.flying = true;
                Region::send_spawn(&mut p, self.bounds, self.view, self.dimension.0);
            }
        }
        let records = std::mem::take(&mut p.mod_data);
        self.put_player_records(records, p.net_id);
        if self.mods.is_some() {
            let event = Event::PlayerJoined(p.net_id.0);
            self.mail.push((p.column(), Mail::Event(event)));
        }
        let anchor = self.anchor_region;
        self.owner.insert(p.id.clone(), anchor);
        if let Some(r) = self.region_mut(anchor) {
            r.insert(p);
        }
    }

    /// Values of a player that arrives, on its new network id, held by the
    /// anchor region until the next restructure moves them after it.
    fn put_player_records(&mut self, records: Vec<Record>, net_id: NetId) {
        if records.is_empty() {
            return;
        }
        for mut record in records {
            record.entity = net_id.0;
            self.mod_dormant.insert(record);
        }
        self.mod_layout_changed = true;
    }

    /// Removes and returns a player's values.
    fn take_player_records(&mut self, net_id: NetId) -> Vec<Record> {
        let mut records = self.mod_dormant.take_entity(net_id.0);
        for r in &mut self.regions {
            if let Some(mut store) = r.ecs.get_resource_mut::<ModStore>() {
                records.extend(store.0.take_entity(net_id.0));
            }
        }
        records
    }

    fn save_player_records(&self, id: &str, records: Vec<Record>) {
        if let Err(e) = save_records(&player_file(&self.dir, id), records) {
            eprintln!("server: saving mod data of player {id}: {e}");
        }
    }

    /// Places component values after territories or entities moved: a
    /// player's or walker's values go to its region; the others to the region
    /// whose territory has their column, or wait dormant.
    // OPEN-QUESTION: 31
    fn redistribute_mod_data(&mut self) {
        if !std::mem::take(&mut self.mod_layout_changed) {
            return;
        }
        for r in &mut self.regions {
            if let Some(mut store) = r.ecs.get_resource_mut::<ModStore>()
                && !store.0.is_empty()
            {
                for record in store.0.drain() {
                    self.mod_dormant.insert(record);
                }
            }
        }
        if self.mod_dormant.is_empty() {
            return;
        }
        let mut entities: HashMap<u64, RegionId> =
            self.walker_owner.iter().map(|(id, &r)| (id.0, r)).collect();
        for r in &self.regions {
            entities.extend(
                r.player_ids()
                    .filter_map(|id| r.player(id))
                    .map(|p| (p.net_id.0, r.id)),
            );
        }
        for record in self.mod_dormant.drain() {
            // A stored walker takes its values with it into dormancy.
            let target = if record.block.is_some() {
                self.coverage.get(&record.anchor).map(|e| e.0)
            } else if self.dormant.contains_key(&NetId(record.entity)) {
                None
            } else {
                entities
                    .get(&record.entity)
                    .copied()
                    .or_else(|| self.coverage.get(&record.anchor).map(|e| e.0))
            };
            match target.and_then(|id| self.regions.iter_mut().find(|r| r.id == id)) {
                Some(r) => r
                    .ecs
                    .get_resource_or_insert_with(ModStore::default)
                    .0
                    .insert(record),
                None => self.mod_dormant.insert(record),
            }
        }
    }

    /// Hands last tick's events and messages to the regions that now own
    /// their columns. A message to nobody's column is dropped; an event goes
    /// to the spawn's region then.
    fn deliver_mail(&mut self) {
        if self.mail.is_empty() {
            return;
        }
        let mut mail = std::mem::take(&mut self.mail);
        for (column, item) in mail.drain(..) {
            let owner = self.coverage.get(&column).map(|e| e.0);
            let target = match (&item, owner) {
                (_, Some(id)) => id,
                (Mail::Message(..), None) => continue,
                (_, None) => self.anchor_region,
            };
            if let Some(r) = self.region_mut(target) {
                r.receive_mail(item);
            }
        }
        self.mail = mail;
    }

    /// Writes component values: players' beside their files, the rest per
    /// dimension. Values of walkers are dropped: walkers are not saved.
    fn save_mod_data(&self) {
        // Without mods and without values there is nothing to write or remove
        // (and the autosave allocates nothing for mods).
        if self.mods.is_none()
            && self.mod_dormant.is_empty()
            && self.regions.iter().all(|r| {
                r.ecs
                    .get_resource::<ModStore>()
                    .is_none_or(|s| s.0.is_empty())
            })
        {
            return;
        }
        let stores = || {
            self.regions
                .iter()
                .filter_map(|r| r.ecs.get_resource::<ModStore>())
                .map(|s| &s.0)
                .chain([&self.mod_dormant])
        };
        let mut players = HashSet::new();
        for r in &self.regions {
            for id in r.player_ids() {
                let Some(net) = r.player(id).map(|p| p.net_id.0) else {
                    continue;
                };
                players.insert(net);
                let records: Vec<Record> = stores()
                    .flat_map(|d| d.records_where(|e| e == net))
                    .collect();
                if !records.is_empty() {
                    self.save_player_records(id, records);
                }
            }
        }
        if !self.mod_persist {
            return;
        }
        let rest: Vec<Record> = stores()
            .flat_map(|d| {
                let mut out = d.records_where(|e| {
                    !players.contains(&e)
                        && !self.walker_owner.contains_key(&NetId(e))
                        && !self.dormant.contains_key(&NetId(e))
                });
                out.extend(d.block_records());
                out
            })
            .collect();
        let path = dimension_file(&self.dir, &self.dimension.1);
        if let Err(e) = save_records(&path, rest) {
            eprintln!("server: saving mod data of {}: {e}", self.dimension.1);
        }
    }

    /// A line of chat to one player.
    fn tell(&self, id: &str, text: &str) {
        let mut end = text.len().min(protocol::MAX_CHAT_LEN);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.send_to(
            id,
            ToConn::Event(ServerEvent::Chat {
                from: String::new(),
                text: text[..end].to_owned(),
            }),
        );
    }

    /// Hands a mod's chat command to the region of the player who ran it,
    /// for the next tick.
    // OPEN-QUESTION: 51 (every player may run a mod's commands).
    fn queue_command(&mut self, id: &str, text: &str) {
        let Some((name, args)) = split_command(text) else {
            return;
        };
        let Some(&rid) = self.owner.get(id) else {
            return;
        };
        let Some(p) = self
            .regions
            .iter()
            .find(|r| r.id == rid)
            .and_then(|r| r.player(id))
            .filter(|p| p.spawned)
        else {
            return;
        };
        let mail = Mail::Command {
            player: p.net_id.0,
            name: name.to_owned(),
            args: args.to_owned(),
        };
        self.mail.push((p.column(), mail));
    }

    /// What mods asked of the world in this tick (engine:api 0.2): replies,
    /// zone changes and grid operations, between region ticks.
    fn apply_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Reply { player, text } => {
                    let to = self.regions.iter().find_map(|r| {
                        r.player_ids()
                            .find(|id| r.player(id).is_some_and(|p| p.net_id.0 == player))
                            .map(str::to_owned)
                    });
                    if let Some(id) = to {
                        self.tell(&id, &text);
                    }
                }
                Effect::DefineZone(zone) => {
                    if let Some(control) = self.zone_control()
                        && let Err(e) = control.define(zone)
                    {
                        eprintln!("server: a mod's zone was refused: {e}");
                    }
                }
                Effect::RemoveZone(id) => {
                    if let Some(control) = self.zone_control()
                        && let Err(e) = control.remove(&id)
                    {
                        eprintln!("server: a mod's zone removal was refused: {e}");
                    }
                }
                #[cfg(feature = "moving_grids")]
                other => self.apply_grid_effect(other),
                #[cfg(not(feature = "moving_grids"))]
                _ => {}
            }
        }
    }

    /// Queues a grid event for the region of `column`, for the next tick.
    #[cfg(feature = "moving_grids")]
    fn grid_event(&mut self, column: ColumnPos, event: GridEvent) {
        if self.mods.is_some() {
            self.mail.push((column, Mail::Grid(event)));
        }
    }

    #[cfg(feature = "moving_grids")]
    fn grid_column(&self, id: sim::grids::GridId) -> ColumnPos {
        self.grid(id)
            .map(|g| crate::grids::column_of(crate::grids::center_of(g)))
            .unwrap_or(ColumnPos { x: 0, z: 0 })
    }

    #[cfg(feature = "moving_grids")]
    fn apply_grid_effect(&mut self, effect: Effect) {
        use sim::grids::GridId;
        let at = |p: [i32; 3]| BlockPos::new(p[0], p[1], p[2]);
        let wire = |p: [i32; 3]| modhost::BlockPos {
            x: p[0],
            y: p[1],
            z: p[2],
        };
        match effect {
            Effect::SetGridBlocks { grid, changes } => {
                let id = GridId(grid);
                let column = self.grid_column(id);
                for (pos, state) in changes {
                    match self.set_grid_block(id, at(pos), world::BlockStateId(state)) {
                        Ok(parts) => {
                            for part in parts {
                                self.grid_event(column, GridEvent::Split((grid, part.0)));
                            }
                        }
                        Err(e) => {
                            self.grid_event(column, GridEvent::Refused((grid, e)));
                            break;
                        }
                    }
                }
            }
            Effect::Assemble { seed, glue } => {
                let column = ColumnPos::of_block(at(seed));
                let result =
                    self.assemble_grid(at(seed), &|s| glue.is_empty() || glue.contains(&s.0));
                let event = match result {
                    Ok(id) => GridEvent::Assembled((wire(seed), id.0)),
                    Err(e) => GridEvent::AssemblyFailed((wire(seed), e)),
                };
                self.grid_event(column, event);
            }
            Effect::Disassemble(grid) => {
                let column = self.grid_column(GridId(grid));
                let event = match self.disassemble_grid(GridId(grid)) {
                    Ok(()) => GridEvent::Disassembled(grid),
                    Err(e) => GridEvent::Refused((grid, e)),
                };
                self.grid_event(column, event);
            }
            _ => {}
        }
    }

    fn region_mut(&mut self, id: RegionId) -> Option<&mut Region> {
        self.regions.iter_mut().find(|r| r.id == id)
    }

    fn player_region(&mut self, player: &str) -> Option<&mut Region> {
        let id = *self.owner.get(player)?;
        self.region_mut(id)
    }

    pub(crate) fn handle(&mut self, msg: ToWorld) {
        match msg {
            ToWorld::Join { id, name, out } => {
                if self.owner.contains_key(&id) {
                    let _ = out.send(ToConn::Kick(
                        KickReason::BadName,
                        format!("{name} is already playing on this server"),
                    ));
                    return;
                }
                let net_id = NetId(self.next_net_id);
                self.next_net_id += 1;
                let mut p = Player {
                    id: id.clone(),
                    name,
                    net_id,
                    correction: None,
                    replicator: Replicator::default(),
                    grids_known: BTreeMap::new(),
                    wants_lod_tiles: false,
                    wants_lod_sections: false,
                    ride: None,
                    out,
                    body: PlayerBody {
                        pos: DVec3::new(WORLD_SPAWN[0], 0.0, WORLD_SPAWN[1]),
                        ..PlayerBody::default()
                    },
                    yaw: 0.0,
                    pitch: 0.0,
                    fly_speed: 1.0,
                    spawned: false,
                    intents: VecDeque::new(),
                    last_tick: None,
                    sent: HashSet::new(),
                    in_flight: 0,
                    complete_at: None,
                    view: self.view,
                    mode: self.modes.default,
                    inventory: Inventory::new(),
                    inv_ack: 0,
                    inv_dirty: false,
                    return_to: None,
                    mod_data: Vec::new(),
                };
                if let Some(s) = players::load(&self.dir, &id) {
                    p.mode = s
                        .game_mode
                        .as_deref()
                        .and_then(GameMode::from_name)
                        .unwrap_or(self.modes.default);
                    p.inventory = crate::region::load_inventory(&s.inventory, &self.registry);
                    p.body.pos = DVec3::from_array(s.pos);
                    // Back onto the ship, wherever it is now; the first
                    // step finds the deck underfoot.
                    #[cfg(feature = "moving_grids")]
                    if let Some(r) = s.ride
                        && let Some(g) = self.grid(sim::grids::GridId(r.grid))
                    {
                        p.body.pos = g.pose.to_world(DVec3::from_array(r.pos));
                    }
                    p.body.flying = s.flying && p.mode.may_fly();
                    p.ride = None;
                    p.yaw = s.yaw;
                    p.pitch = s.pitch;
                    if s.fly_speed > 0.0 {
                        p.fly_speed = s.fly_speed;
                    }
                    Region::send_spawn(&mut p, self.bounds, self.view, self.dimension.0);
                }
                // A new player waits in the spawn region (its region's tick
                // spawns it on the ground); the restructure moves a returning
                // one to where it stands.
                if p.spawned && self.mods.is_some() {
                    let column = p.column();
                    self.mail
                        .push((column, Mail::Event(Event::PlayerJoined(p.net_id.0))));
                }
                let records = load_records(&player_file(&self.dir, &id));
                let anchor = self.anchor_region;
                self.owner.insert(id, anchor);
                self.put_player_records(records, p.net_id);
                if let Some(r) = self.region_mut(anchor) {
                    r.insert(p);
                }
            }
            ToWorld::Intents {
                id,
                intents,
                ack_snapshot,
            } => {
                if let Some(r) = self.player_region(&id)
                    && let Some(mut p) = r.player_mut(&id)
                    && p.spawned
                {
                    p.replicator.ack(ack_snapshot);
                    for i in intents {
                        let newer = p.last_tick.is_none_or(|t| i.tick > t)
                            && p.intents.back().is_none_or(|b| i.tick > b.tick);
                        if newer {
                            p.intents.push_back(i);
                        }
                    }
                    while p.intents.len() > crate::region::MAX_QUEUED_INTENTS {
                        p.intents.pop_front();
                    }
                }
            }
            ToWorld::Delivered { id, pos, ok } => {
                if let Some(r) = self.player_region(&id)
                    && let Some(mut p) = r.player_mut(&id)
                {
                    p.in_flight = p.in_flight.saturating_sub(1);
                    if !ok {
                        p.sent.remove(&pos);
                        p.complete_at = None;
                    }
                }
            }
            ToWorld::Edit {
                id,
                seq,
                pos,
                edit,
                allowed,
                dimension,
            } => {
                // An edit made in another dimension (just before a travel)
                // is refused: the client rolls it back.
                let allowed = allowed
                    && (matches!(edit, Edit::Inventory(_)) || dimension == self.dimension.0);
                if let Some(r) = self.player_region(&id) {
                    r.edits.push(EditRequest {
                        id,
                        seq,
                        pos,
                        edit,
                        allowed,
                    });
                }
            }
            ToWorld::ViewDistance { id, columns } => {
                let view = self.view;
                if let Some(r) = self.player_region(&id)
                    && let Some(mut p) = r.player_mut(&id)
                {
                    let columns = columns.clamp(2, view);
                    if columns != p.view {
                        p.view = columns;
                        // Rescan: a larger view has new columns to send (a
                        // smaller one forgets the far ones on that scan).
                        p.complete_at = None;
                    }
                }
            }
            ToWorld::SetGameMode { id, mode } => {
                let allow = self.modes.allow_switch;
                if let Some(r) = self.player_region(&id)
                    && let Some(mut p) = r.player_mut(&id)
                    && allow
                    && p.mode != mode
                {
                    p.mode = mode;
                    if !mode.may_fly() {
                        // Lands: the next intent's hash check corrects the
                        // client.
                        p.body.flying = false;
                        p.ride = None;
                    }
                    let _ = p.out.send(ToConn::Event(protocol::ServerEvent::GameMode {
                        mode: mode.to_wire(),
                    }));
                }
            }
            // A command of a mod; the server's own names are not theirs.
            ToWorld::Chat { id, text }
                if self
                    .mods
                    .as_ref()
                    .is_some_and(|m| split_command(&text).is_some_and(|c| m.has_command(c.0))) =>
            {
                self.queue_command(&id, &text);
            }
            // The node routes its own commands; the test ships work in any
            // world.
            ToWorld::Chat { id, text } if self.test_commands && mod_command(&text).is_some() => {
                match mod_command(&text) {
                    Some(ModCommand::Profile) => {
                        for line in self.mod_profile() {
                            self.tell(&id, &line);
                        }
                    }
                    Some(ModCommand::Reload(target)) => {
                        if let Some(mods) = &self.mods {
                            mods.request_reload(target);
                            self.tell(&id, "reloading mods");
                        }
                    }
                    None => {}
                }
            }
            ToWorld::ModProfile(reply) => {
                let _ = reply.send(self.mod_profile());
            }
            ToWorld::ReloadMods(target) => {
                if let Some(mods) = &self.mods {
                    mods.request_reload(target);
                }
            }
            #[cfg(not(feature = "moving_grids"))]
            ToWorld::Chat { .. } => {}
            #[cfg(feature = "moving_grids")]
            ToWorld::Chat { id, text } => {
                let mut words = text.split_whitespace();
                if self.test_commands && words.next() == Some(GRID_COMMAND) {
                    let count = words.next().and_then(|w| w.parse().ok());
                    if let Err(text) = self.drop_test_ships(&id, count.unwrap_or(1)) {
                        self.send_to(
                            &id,
                            ToConn::Event(ServerEvent::Chat {
                                from: String::new(),
                                text,
                            }),
                        );
                    }
                }
            }
            ToWorld::Travel { .. } | ToWorld::Instance(_) => {}
            ToWorld::WantsLod { id, voxel } => {
                if let Some(r) = self.player_region(&id)
                    && let Some(mut p) = r.player_mut(&id)
                {
                    if voxel {
                        p.wants_lod_sections = true;
                    } else {
                        p.wants_lod_tiles = true;
                    }
                }
            }
            ToWorld::Leave { id } => {
                let Some(rid) = self.owner.remove(&id) else {
                    return;
                };
                let dim = self.dimension.1.clone();
                let (physics, swim) = (self.physics.clone(), self.swim.clone());
                let p = self
                    .region_mut(rid)
                    .and_then(|r| r.take_leaving(&id, &physics, &swim));
                let Some(p) = p else { return };
                let records = self.take_player_records(p.net_id);
                self.save_player_records(&id, records);
                if p.spawned {
                    if self.mods.is_some() {
                        let event = Event::PlayerLeft(p.net_id.0);
                        self.mail.push((p.column(), Mail::Event(event)));
                    }
                    if let Err(e) =
                        players::save(&self.dir, &id, &saved_in(&p, &dim, &self.registry))
                    {
                        eprintln!("server: saving player {}: {e}", p.name);
                    }
                }
            }
        }
    }

    /// Loaded and generated columns: into the cache, and live into the
    /// region whose territory covers them.
    fn receive_columns(&mut self) {
        let mut arrived: Vec<(ColumnPos, Option<Loaded>)> = Vec::new();
        // Generated columns are written to the world's region files at once
        // (T1-34), so coming back loads them (≈ 45 µs) instead of generating
        // them again; one batch per tick, two syncs per region file.
        let mut generated: Vec<ColumnRecord> = Vec::new();
        while let Ok(reply) = self.storage.rx.try_recv() {
            match reply {
                Reply::Loaded(pos, Some(c)) => arrived.push((pos, Some(c))),
                Reply::Loaded(pos, None) => {
                    let (pipeline, ctx, registry) = (
                        Arc::clone(&self.pipeline),
                        Arc::clone(&self.context),
                        Arc::clone(&self.registry),
                    );
                    let dim = self.dimension.0;
                    let class = if self.ahead.pending.contains(&pos) {
                        Priority::Background
                    } else {
                        Priority::Visible
                    };
                    self.jobs.submit(class, CancelToken::new(), move |_| {
                        let col = pipeline.generate(&ctx, pos).into_column(&registry);
                        Job::Generated(pos, col.and_then(|c| encode(&c, dim).ok().map(|b| (c, b))))
                    });
                }
                Reply::Error(e) => eprintln!("server: {e}"),
            }
        }
        for job in self
            .jobs
            .drain_completed()
            .filter_map(|j| j.downcast::<Job>())
            .collect::<Vec<_>>()
        {
            match job {
                Job::Generated(pos, c) => {
                    if let Some((col, _)) = &c {
                        generated.push(record(col));
                    }
                    arrived.push((pos, c));
                }
                Job::Path(id, path) => self.apply_path(id, path),
                Job::Decoded(pos, c) => {
                    self.decoding.remove(&pos);
                    if let Some(col) = c
                        && let Some(&(rid, _)) = self.coverage.get(&pos)
                        && let Some(r) = self.region_mut(rid)
                        && r.map.column(pos).is_none()
                    {
                        let _ = r.map.insert_column(col);
                    }
                }
            }
        }
        if !generated.is_empty() {
            let _ = self.storage.tx.send(Request::Save(generated));
        }
        if arrived.is_empty() {
            return;
        }
        let mut voxel_feed = Vec::new();
        for (pos, c) in arrived {
            self.pending.remove(&pos);
            self.ahead.seen.insert(pos);
            let ahead = self.ahead.pending.remove(&pos);
            let Some((column, bytes)) = c else {
                eprintln!("server: column {pos:?} could not be loaded or generated");
                continue;
            };
            if ahead {
                // Only for the voxel LOD: no player needs it yet.
                voxel_feed.push((pos, column.sections().to_vec()));
                continue;
            }
            self.cache.insert(pos, bytes);
            if self.voxel_lod.is_some() {
                voxel_feed.push((pos, column.sections().to_vec()));
            }
            if let Some(&(rid, _)) = self.coverage.get(&pos)
                && let Some(r) = self.region_mut(rid)
                && r.map.column(pos).is_none()
            {
                let _ = r.map.insert_column(column);
            }
        }
        if let Some(v) = &self.voxel_lod {
            v.columns(self.dimension.0, voxel_feed);
        }
    }

    /// The partition members: the spawn anchor and every player.
    fn members(&self) -> Vec<Member> {
        let mut m = vec![Member {
            key: ANCHOR.into(),
            column: spawn_column(),
            radius: SPAWN_KEEP,
            region: Some(self.anchor_region),
        }];
        for r in &self.regions {
            for id in r.player_ids() {
                if let Some(p) = r.player(id) {
                    m.push(Member {
                        key: id.to_owned(),
                        column: p.column(),
                        radius: self.sim + 1,
                        region: Some(r.id),
                    });
                }
            }
        }
        #[cfg(feature = "moving_grids")]
        self.grid_members(&mut m);
        m.sort_by(|a, b| a.key.cmp(&b.key));
        m
    }

    /// Recomputes the partition and moves players and live columns
    /// (merge and split, `PostTick`). When only positions changed and every
    /// member keeps its region, the territories are updated incrementally:
    /// a member that crossed a column border adds and removes only the edge
    /// strips of its area.
    pub fn restructure(&mut self) {
        let members = self.members();
        let same_keys = members.len() == self.last_members.len()
            && members
                .iter()
                .zip(&self.last_members)
                .all(|(m, l)| m.key == l.0);
        if same_keys
            && members
                .iter()
                .zip(&self.last_members)
                .all(|(m, l)| m.column == l.1)
        {
            self.fill_territories();
            return;
        }
        self.mod_layout_changed = true;
        let assigned = partition(&members, &mut self.next_region_id);
        let same_partition = same_keys
            && members
                .iter()
                .zip(&assigned)
                .all(|(m, &a)| m.region == Some(a));
        if same_partition {
            self.shift_territories(&members);
        } else {
            self.repartition(&members, &assigned);
        }
        self.last_members = members
            .iter()
            .zip(&assigned)
            .map(|(m, &a)| (m.key.clone(), m.column, a))
            .collect();
        self.fill_territories();
    }

    fn area(m: &Member) -> impl Iterator<Item = ColumnPos> + '_ {
        (-m.radius..=m.radius).flat_map(move |dx| {
            (-m.radius..=m.radius).map(move |dz| ColumnPos {
                x: m.column.x + dx,
                z: m.column.z + dz,
            })
        })
    }

    /// Positions changed, regions did not: move area strips.
    fn shift_territories(&mut self, members: &[Member]) {
        let mut uncovered: Vec<ColumnPos> = Vec::new();
        for (m, last) in members.iter().zip(self.last_members.clone()) {
            if m.column == last.1 {
                continue;
            }
            let rid = m.region.unwrap_or_default();
            let old = Member {
                column: last.1,
                ..m.clone()
            };
            for c in Self::area(&old) {
                if !m.covers(c)
                    && let Some(e) = self.coverage.get_mut(&c)
                {
                    e.1 -= 1;
                    if e.1 == 0 {
                        uncovered.push(c);
                    }
                }
            }
            for c in Self::area(m) {
                if old.covers(c) {
                    continue;
                }
                let e = self.coverage.entry(c).or_insert((rid, 0));
                if e.1 == 0 {
                    self.to_fill.push(c);
                }
                e.1 += 1;
            }
        }
        let mut released = Vec::new();
        uncovered.sort_by_key(|c| (c.x, c.z));
        uncovered.dedup();
        for c in uncovered {
            let Some(&(rid, 0)) = self.coverage.get(&c) else {
                continue; // covered again by another member
            };
            self.coverage.remove(&c);
            if let Some(r) = self.regions.iter_mut().find(|r| r.id == rid)
                && let Some(col) = r.map.remove_column(c)
                && r.unsaved.remove(&c)
            {
                released.push(record(&col));
            }
        }
        if !released.is_empty() {
            let _ = self.storage.tx.send(Request::Save(released));
        }
    }

    /// Regions merged, split, appeared or a member joined or left: move
    /// players and live columns to the new partition.
    fn repartition(&mut self, members: &[Member], assigned: &[RegionId]) {
        let wanted: BTreeMap<RegionId, ()> = assigned.iter().map(|&r| (r, ())).collect();
        for &rid in wanted.keys() {
            if !self.regions.iter().any(|r| r.id == rid) {
                self.regions
                    .push(Region::new(rid, Arc::clone(&self.registry), self.bounds));
            }
        }
        // Players move (ECS entity → ECS entity, by stable ID).
        for (m, &to) in members.iter().zip(assigned) {
            if m.key == ANCHOR {
                self.anchor_region = to;
                continue;
            }
            #[cfg(feature = "moving_grids")]
            if m.key.starts_with(crate::grids::GRID_KEY) {
                continue; // grids follow in `relocate_grids`
            }
            let from = m.region.unwrap_or(to);
            if from == to {
                continue;
            }
            let p = self.region_mut(from).and_then(|r| r.take(&m.key));
            if let (Some(p), Some(r)) = (p, self.region_mut(to)) {
                r.insert(p);
                self.owner.insert(m.key.clone(), to);
            }
        }
        // The territory from scratch.
        self.coverage.clear();
        for (m, &to) in members.iter().zip(assigned) {
            let m = Member {
                region: Some(to),
                ..m.clone()
            };
            for c in Self::area(&m) {
                self.coverage.entry(c).or_insert((to, 0)).1 += 1;
            }
        }
        // Live columns follow the territories.
        let mut moving: Vec<(RegionId, Column, bool)> = Vec::new();
        let mut released: Vec<ColumnRecord> = Vec::new();
        for r in &mut self.regions {
            let mut gone: Vec<ColumnPos> = r
                .map
                .column_positions()
                .filter(|c| self.coverage.get(c).map(|e| e.0) != Some(r.id))
                .collect();
            gone.sort_by_key(|c| (c.x, c.z));
            for c in gone {
                let Some(col) = r.map.remove_column(c) else {
                    continue;
                };
                let unsaved = r.unsaved.remove(&c);
                match self.coverage.get(&c) {
                    // Edited columns stay edited with their new owner.
                    Some(&(to, _)) => moving.push((to, col, unsaved)),
                    None if unsaved => released.push(record(&col)),
                    None => {}
                }
            }
        }
        for (to, col, unsaved) in moving {
            let pos = col.pos();
            if let Some(r) = self.region_mut(to) {
                let _ = r.map.insert_column(col);
                if unsaved {
                    r.unsaved.insert(pos);
                }
            }
        }
        if !released.is_empty() {
            let _ = self.storage.tx.send(Request::Save(released));
        }
        // Component values are placed again after this (no region's are lost
        // with it), and events waiting for a region that goes are kept.
        for r in &mut self.regions {
            if let Some(mut store) = r.ecs.get_resource_mut::<ModStore>() {
                for record in store.0.drain() {
                    self.mod_dormant.insert(record);
                }
            }
        }
        // Regions with nobody (and not the spawn's) disappear.
        let anchor = self.anchor_region;
        self.regions.retain(|r| {
            r.id == anchor || !r.index.is_empty() || !r.map.is_empty() || r.has_grids()
        });
        self.regions.sort_by_key(|r| r.id);
        // Nearest to a member first (players need the ground under them).
        let mut nearest: HashMap<ColumnPos, i32> = HashMap::with_capacity(self.coverage.len());
        for m in members {
            for c in Self::area(m) {
                let d = chebyshev(c, m.column);
                let e = nearest.entry(c).or_insert(d);
                *e = (*e).min(d);
            }
        }
        let mut all: Vec<(i32, ColumnPos)> = nearest.into_iter().map(|(c, d)| (d, c)).collect();
        all.sort_by_key(|&(d, c)| (d, c.x, c.z));
        self.to_fill = all.into_iter().map(|(_, c)| c).collect();
    }

    /// Makes territory columns live: decoded from the cache (bounded per
    /// tick) or requested from storage and generation.
    fn fill_territories(&mut self) {
        if self.to_fill.is_empty() {
            self.centre_ahead_on_players();
            self.request_ahead();
            return;
        }
        let list = std::mem::take(&mut self.to_fill);
        let mut decoded = 0;
        let mut wanted = Vec::new();
        for c in list {
            let Some(&(rid, _)) = self.coverage.get(&c) else {
                continue; // no longer in any territory
            };
            let Some(r) = self.regions.iter_mut().find(|r| r.id == rid) else {
                continue;
            };
            if r.map.column(c).is_some() {
                continue;
            }
            if self.decoding.contains(&c) {
                continue;
            }
            match self.cache.get(&c) {
                Some(bytes) if decoded < MAX_DECODES_PER_TICK => {
                    // Decoding takes ≈ 0.1–0.3 ms: on the job pool, not in the tick.
                    let (bytes, registry) = (Arc::clone(bytes), Arc::clone(&self.registry));
                    self.decoding.insert(c);
                    self.jobs
                        .submit(Priority::Visible, CancelToken::new(), move |_| {
                            Job::Decoded(c, decode(&bytes, &registry))
                        });
                    decoded += 1;
                }
                // Over this tick's budget: next tick.
                Some(_) => self.to_fill.push(c),
                // It arrives through `receive_columns`, which makes it live.
                None => wanted.push(c),
            }
        }
        let left = self.request(wanted);
        self.to_fill.extend(left);
        self.request_ahead();
    }

    /// Requests columns from storage (generation if never saved). Returns
    /// those left over because too many are already in flight.
    fn request(&mut self, columns: Vec<ColumnPos>) -> Vec<ColumnPos> {
        let mut left = Vec::new();
        for c in columns {
            if self.cache.contains_key(&c) || self.pending.contains(&c) {
                continue;
            }
            if self.pending.len() >= MAX_PENDING {
                left.push(c);
                continue;
            }
            self.pending.insert(c);
            // Already asked for ahead: its reply now counts as play.
            if self.ahead.pending.remove(&c) {
                continue;
            }
            let _ = self.storage.tx.send(Request::Load(c));
        }
        left
    }

    /// A finished path job: the entity follows it from this tick on (it may
    /// have moved to another region meanwhile, or gone dormant).
    fn apply_path(&mut self, id: NetId, path: Option<Vec<BlockPos>>) {
        self.entity_stats.paths_done += 1;
        let tick = self.ticks;
        let Some(&rid) = self.walker_owner.get(&id) else {
            if let Some(w) = self.dormant.get_mut(&id) {
                w.waiting = false;
            }
            return;
        };
        if let Some(r) = self.region_mut(rid)
            && let Some(mut w) = r.walker_mut(id)
        {
            let latency = tick.saturating_sub(w.requested_at);
            w.waiting = false;
            w.path = path.unwrap_or_default();
            w.next = 0;
            self.entity_stats.latency_ticks.push(latency);
        }
    }

    /// Entities follow the territories: into the region covering their
    /// column, or dormant (stored, not simulated) outside every territory.
    fn relocate_walkers(&mut self) {
        let mut moves: Vec<(RegionId, NetId, Option<RegionId>)> = Vec::new();
        for r in &self.regions {
            for w in r.walkers() {
                let c = ColumnPos::of_block(w.cell());
                let to = self.coverage.get(&c).map(|e| e.0);
                if to != Some(r.id) {
                    moves.push((r.id, w.net_id, to));
                }
            }
        }
        let limit = self.walker_limit;
        self.mod_layout_changed |= !moves.is_empty();
        for (from, id, to) in moves {
            let Some(w) = self.region_mut(from).and_then(|r| r.take_walker(id)) else {
                continue;
            };
            // A full region keeps newcomers stored, not simulated.
            let to = to.filter(|&to| {
                self.regions
                    .iter()
                    .find(|r| r.id == to)
                    .is_some_and(|r| r.walkers.len() < limit)
            });
            match to.and_then(|to| self.region_mut(to).map(|r| (to, r))) {
                Some((to, r)) => {
                    r.insert_walker(w);
                    self.walker_owner.insert(id, to);
                }
                None => {
                    self.walker_owner.remove(&id);
                    self.dormant.insert(id, w);
                }
            }
        }
        if self.dormant.is_empty() {
            return;
        }
        let wake: Vec<(NetId, RegionId)> = self
            .dormant
            .iter()
            .filter_map(|(&id, w)| {
                let c = ColumnPos::of_block(w.cell());
                self.coverage.get(&c).map(|e| (id, e.0))
            })
            .collect();
        let mut over = 0;
        for (id, to) in wake {
            let room = self
                .regions
                .iter()
                .find(|r| r.id == to)
                .is_some_and(|r| r.walkers.len() < limit);
            if !room {
                over += 1;
                continue;
            }
            if let Some(w) = self.dormant.remove(&id) {
                self.mod_layout_changed = true;
                let Some(r) = self.region_mut(to) else {
                    self.dormant.insert(id, w);
                    continue;
                };
                r.insert_walker(w);
                self.walker_owner.insert(id, to);
            }
        }
        self.over_limit = over;
    }

    /// Spawns test entities around `center` (on the ground once their
    /// column is live). Returns their IDs.
    pub fn spawn_walkers(&mut self, center: DVec3, count: usize, radius: f64) -> Vec<NetId> {
        let mut ids = Vec::with_capacity(count);
        for i in 0..count {
            let id = NetId(self.next_net_id);
            self.next_net_id += 1;
            // A deterministic spread (golden angle spiral).
            let a = i as f64 * 2.399_963;
            let d = radius * ((i as f64 + 0.5) / count.max(1) as f64).sqrt();
            let pos = DVec3::new(
                center.x + d * libm::cos(a),
                center.y,
                center.z + d * libm::sin(a),
            );
            self.dormant.insert(id, Walker::new(id, pos, false));
            ids.push(id);
        }
        self.relocate_walkers();
        ids
    }

    /// Where an entity is, if it exists.
    #[must_use]
    pub fn walker_pos(&self, id: NetId) -> Option<DVec3> {
        if let Some(w) = self.dormant.get(&id) {
            return Some(w.body.pos);
        }
        let rid = self.walker_owner.get(&id)?;
        self.regions
            .iter()
            .find(|r| r.id == *rid)?
            .walkers()
            .find(|w| w.net_id == id)
            .map(|w| w.body.pos)
    }

    /// Entity simulation counters (the T2-07 measurement); `take` drains
    /// the latency samples.
    pub fn entity_stats(&mut self) -> EntityStats {
        let s = std::mem::take(&mut self.entity_stats);
        EntityStats {
            live: self.regions.iter().map(|r| r.walkers.len()).sum(),
            dormant: self.dormant.len(),
            in_flight: self
                .regions
                .iter()
                .flat_map(Region::walkers)
                .filter(|w| w.waiting)
                .count(),
            over_limit: self.over_limit,
            ..s
        }
    }

    fn exchange(&mut self) {
        // Block changes for players of other regions, and fresh cache bytes
        // of edited columns.
        let mut all_changes: Vec<(RegionId, ColumnPos, BlockChange)> = Vec::new();
        let mut edited: BTreeMap<ColumnPos, RegionId> = BTreeMap::new();
        let mut needs: Vec<(i32, ColumnPos)> = Vec::new();
        let mut paths: Vec<crate::entities::PathRequest> = Vec::new();
        // Fragile grid blocks broken by the step (T4-04); the grid may
        // fall apart, its parts join the regions at the next tick.
        #[cfg(feature = "moving_grids")]
        for i in self
            .regions
            .iter_mut()
            .flat_map(|r| std::mem::take(&mut r.out.impacts))
            .collect::<Vec<_>>()
        {
            // A block of a grid that an earlier break moved to a new part
            // is already air here.
            let column = self.grid_column(i.grid);
            if let Ok(parts) = self.set_grid_block(i.grid, i.block, world::BlockStateId::AIR) {
                for part in parts {
                    self.grid_event(column, GridEvent::Split((i.grid.0, part.0)));
                }
                let pos = modhost::BlockPos {
                    x: i.block.x,
                    y: i.block.y,
                    z: i.block.z,
                };
                self.grid_event(column, GridEvent::Impact((i.grid.0, pos)));
            }
        }
        // Mods' requests, in region order.
        let effects: Vec<Effect> = self
            .regions
            .iter_mut()
            .flat_map(|r| std::mem::take(&mut r.out.effects))
            .collect();
        self.apply_effects(effects);
        for r in &mut self.regions {
            self.entity_stats.max_requests_per_region = self
                .entity_stats
                .max_requests_per_region
                .max(r.out.path_requests.len());
            self.entity_stats.decisions += r.out.decisions;
            self.entity_stats.simulated += r.out.simulated;
            paths.append(&mut r.out.path_requests);
            self.corrections += r.out.corrections;
            self.zone_refusals += r.out.zone_refusals;
            self.edit_count += r.out.changes.len() as u64;
            for &(c, b) in &r.out.changes {
                all_changes.push((r.id, c, b));
                edited.insert(c, r.id);
            }
            needs.append(&mut r.out.needs);
            self.held += r.out.held;
            // In region order, then in the order of sending.
            self.mail.append(&mut r.out.mail);
        }
        // Changes made between ticks: every player that has the column gets
        // them (`RegionId(0)` is no region).
        for (rid, c, b) in std::mem::take(&mut self.native_changes) {
            all_changes.push((RegionId(0), c, b));
            edited.insert(c, rid);
        }
        self.refill_voxel_lod(edited.keys().copied());
        for (&c, &rid) in &edited {
            if let Some(r) = self.regions.iter().find(|r| r.id == rid)
                && let Some(col) = r.map.column(c)
                && let Ok(bytes) = encode(col, self.dimension.0)
            {
                self.cache.insert(c, bytes);
                if let Some(v) = &self.voxel_lod {
                    v.columns(self.dimension.0, vec![(c, col.sections().to_vec())]);
                }
                if let Some(lod) = &self.lod {
                    let surface = crate::lod::ColumnSurface::of(col);
                    let tiles = lod.column_edited(self.dimension.0, c, surface);
                    self.lod_dirty.extend(tiles);
                    self.lod_unsaved = true;
                }
            }
        }
        // Far-LOD tiles edits changed, at most once a second (T1-43): a
        // player building does not make clients refetch tiles every tick.
        if !self.lod_dirty.is_empty() && self.ticks % LOD_CHANGED_TICKS == 0 {
            let tiles: Vec<protocol::LodTileXz> = self.lod_dirty.drain().collect();
            for r in &self.regions {
                for id in r.player_ids() {
                    let Some(p) = r.player(id).filter(|p| p.wants_lod_tiles) else {
                        continue;
                    };
                    for chunk in tiles.chunks(protocol::MAX_LOD_CHANGED) {
                        let _ = p.out.send(ToConn::Event(ServerEvent::LodChanged {
                            dimension: self.dimension.0,
                            tiles: chunk.to_vec(),
                        }));
                    }
                }
            }
        }
        // Voxel LOD sections that changed or became complete (T1-59), at
        // the same pace.
        if self.ticks % LOD_CHANGED_TICKS == 0
            && let Some(v) = &self.voxel_lod
        {
            let sections: Vec<protocol::LodSectionKey> = v
                .take_changed(self.dimension.0)
                .into_iter()
                .map(|(level, (x, y, z))| protocol::LodSectionKey { level, x, y, z })
                .collect();
            if !sections.is_empty() {
                for r in &self.regions {
                    for id in r.player_ids() {
                        let Some(p) = r.player(id).filter(|p| p.wants_lod_sections) else {
                            continue;
                        };
                        for chunk in sections.chunks(protocol::MAX_LOD_SECTIONS_CHANGED) {
                            let _ = p.out.send(ToConn::Event(ServerEvent::LodSectionsChanged {
                                dimension: self.dimension.0,
                                sections: chunk.to_vec(),
                            }));
                        }
                    }
                }
            }
        }
        if !all_changes.is_empty() {
            for r in &self.regions {
                for id in r.player_ids() {
                    let Some(p) = r.player(id) else { continue };
                    let mine: Vec<BlockChange> = all_changes
                        .iter()
                        .filter(|(from, c, _)| *from != r.id && p.sent.contains(c))
                        .map(|(_, _, b)| *b)
                        .collect();
                    for chunk in mine.chunks(MAX_BLOCK_CHANGES) {
                        let _ = p.out.send(ToConn::Event(ServerEvent::BlockChanges {
                            dimension: self.dimension.0,
                            changes: chunk.to_vec(),
                        }));
                    }
                }
            }
        }
        // Columns players should see, nearest first per region order.
        // Nearest and ahead first across all players (T2-10).
        needs.sort_by_key(|&(s, c)| (s, c.x, c.z));
        let mut seen = HashSet::new();
        let needs: Vec<ColumnPos> = needs
            .into_iter()
            .filter_map(|(_, c)| seen.insert(c).then_some(c))
            .collect();
        // Leftovers are asked for again next tick.
        let _ = self.request(needs);
        // Path jobs: near entities first (`Visible`), the rest `Prefetch`.
        self.entity_stats.requested += paths.len() as u64;
        for req in paths {
            let class = if req.near {
                Priority::Visible
            } else {
                Priority::Prefetch
            };
            self.jobs.submit(class, CancelToken::new(), move |_| {
                Job::Path(req.net_id, astar(&req.grid, req.start, req.goal))
            });
        }
        // The snapshot for the next tick (other regions read it).
        self.snapshot_players.clear();
        for r in &self.regions {
            for id in r.player_ids() {
                if let Some(p) = r.player(id).filter(|p| p.spawned) {
                    self.snapshot_players.push(PlayerSnapshot::of(p, r.id));
                }
            }
            for w in r.walkers() {
                self.snapshot_players
                    .push(PlayerSnapshot::of_walker(w, r.id));
            }
        }
        #[cfg(feature = "moving_grids")]
        self.replicate_grids();
        // Autosave (players and edited columns stay loaded).
        if self.ticks > 0 && self.ticks % (AUTOSAVE_SECONDS * u64::from(TICK_RATE)) == 0 {
            self.autosave();
        }
        // Drop cached columns nobody can see (every second).
        if self.ticks % u64::from(TICK_RATE) == 0 {
            self.evict();
        }
    }

    fn evict(&mut self) {
        // Each player keeps its own view (T1-30); the grid cells use the
        // world's, the largest.
        let keep = self.view + UNLOAD_MARGIN;
        let centers: Vec<(ColumnPos, i32)> = self
            .regions
            .iter()
            .flat_map(|r| {
                r.player_ids()
                    .filter_map(|id| r.player(id))
                    .map(|p| (p.column(), p.view.min(self.view) + UNLOAD_MARGIN))
            })
            .collect();
        let live: HashSet<ColumnPos> = self
            .regions
            .iter()
            .flat_map(|r| r.map.column_positions())
            .collect();
        // Players hashed into cells of `keep + 1` columns: a cached column
        // only checks the players of its own and the 8 neighboring cells.
        let cell = keep + 1;
        let key = |c: ColumnPos| (c.x.div_euclid(cell), c.z.div_euclid(cell));
        let mut grid: HashMap<(i32, i32), Vec<(ColumnPos, i32)>> = HashMap::new();
        for (p, k) in centers {
            grid.entry(key(p)).or_default().push((p, k));
        }
        self.cache.retain(|c, _| {
            if live.contains(c) || chebyshev(*c, spawn_column()) <= SPAWN_KEEP {
                return true;
            }
            let (gx, gz) = key(*c);
            (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    grid.get(&(gx + dx, gz + dz))
                        .is_some_and(|ps| ps.iter().any(|&(p, k)| chebyshev(*c, p) <= k))
                })
            })
        });
    }

    /// Saves now what the 30-second autosave saves: edited columns, players
    /// and grids (tools and tests).
    pub fn autosave_now(&mut self) {
        self.autosave();
    }

    /// Writes edited live columns and every player (they stay loaded).
    fn autosave(&mut self) {
        let mut records = Vec::new();
        let dim = self.dimension.1.clone();
        for r in &mut self.regions {
            for c in r.unsaved.drain() {
                if let Some(col) = r.map.column(c) {
                    records.push(record(col));
                }
            }
            for id in r.player_ids() {
                if let Some(p) = r.player(id).filter(|p| p.spawned)
                    && let Err(e) = players::save(&self.dir, id, &saved_in(p, &dim, &self.registry))
                {
                    eprintln!("server: saving player {}: {e}", p.name);
                }
            }
        }
        if !records.is_empty() {
            let _ = self.storage.tx.send(Request::Save(records));
        }
        #[cfg(feature = "moving_grids")]
        self.save_grids();
        self.save_lod();
        self.save_mod_data();
    }

    fn shutdown(&mut self) {
        // Before the players leave their regions.
        self.save_mod_data();
        #[cfg(feature = "moving_grids")]
        self.save_grids();
        self.save_lod();
        if let Some(v) = &self.voxel_lod {
            // Every fed column in, every changed group on disk.
            v.flush();
        }
        self.subsystems.shutdown();
        let mut records = Vec::new();
        let (physics, swim) = (self.physics.clone(), self.swim.clone());
        let dim = self.dimension.1.clone();
        for r in &mut self.regions {
            let ids: Vec<String> = r.player_ids().map(str::to_owned).collect();
            for id in ids {
                if let Some(p) = r.take_leaving(&id, &physics, &swim) {
                    let _ = p.out.send(ToConn::Kick(
                        KickReason::ShuttingDown,
                        "The server is shutting down".into(),
                    ));
                    if p.spawned
                        && let Err(e) =
                            players::save(&self.dir, &id, &saved_in(&p, &dim, &self.registry))
                    {
                        eprintln!("server: saving player {}: {e}", p.name);
                    }
                }
            }
            for &c in &r.unsaved {
                if let Some(col) = r.map.column(c) {
                    records.push(record(col));
                }
            }
        }
        if !records.is_empty() {
            let _ = self.storage.tx.send(Request::Save(records));
        }
        self.storage.stop();
    }

    /// The zone API handle, when the build runs `zones` (T4-08).
    #[must_use]
    pub fn zone_control(&self) -> Option<crate::zones::ZoneControl> {
        self.subsystems.zone_control()
    }

    /// The capabilities whose subsystems run in this world (ADR-0018).
    #[must_use]
    pub fn capabilities(&self) -> world::Capabilities {
        self.subsystems.capabilities()
    }

    /// Player-ticks spent held at the edge of the loaded world (T2-10).
    #[must_use]
    pub fn held_ticks(&self) -> u64 {
        self.held
    }

    /// Whether a player stands in a live column of its region, and its
    /// position (T2-10 checks: never inside unloaded terrain).
    #[must_use]
    pub fn player_on_loaded(&self, id: &str) -> Option<(bool, DVec3)> {
        let rid = self.owner.get(id)?;
        let r = self.regions.iter().find(|r| r.id == *rid)?;
        let p = r.player(id)?;
        Some((r.map.column(p.column()).is_some(), p.body.pos))
    }

    /// Player steps undone by zone entry rules so far (T4-08).
    #[must_use]
    pub fn zone_refusals(&self) -> u64 {
        self.zone_refusals
    }

    /// Corrections issued so far (metrics and tests).
    #[must_use]
    pub fn corrections(&self) -> u64 {
        self.corrections
    }

    /// Accepted block edits so far (metrics and tests).
    #[must_use]
    pub fn edits(&self) -> u64 {
        self.edit_count
    }

    /// Timing of the last tick.
    #[must_use]
    pub fn times(&self) -> TickTimes {
        self.times
    }

    /// Regions with their sorted player IDs, by region ID.
    #[must_use]
    pub fn regions(&self) -> Vec<(RegionId, Vec<String>)> {
        self.regions
            .iter()
            .map(|r| (r.id, r.player_ids().map(str::to_owned).collect()))
            .collect()
    }

    /// Players across all regions.
    #[must_use]
    pub fn player_count(&self) -> usize {
        self.regions.iter().map(|r| r.index.len()).sum()
    }

    /// Live columns across all regions and cached columns.
    #[must_use]
    pub fn columns(&self) -> (usize, usize) {
        (
            self.regions.iter().map(Region::live_columns).sum(),
            self.cache.len(),
        )
    }

    /// A hash of the partition and every player's simulated state
    /// (reproducibility: same inputs and partitioning → same hash).
    #[must_use]
    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        for r in &self.regions {
            eat(&r.id.0.to_le_bytes());
            for id in r.player_ids() {
                eat(id.as_bytes());
                if let Some(p) = r.player(id) {
                    for v in p.body.pos.to_array().iter().chain(&p.body.vel.to_array()) {
                        eat(&v.to_bits().to_le_bytes());
                    }
                }
            }
        }
        h
    }

    /// Adds a spawned player without a connection (tests and benchmarks).
    #[doc(hidden)]
    pub fn insert_player_for_test(&mut self, id: &str, pos: DVec3, out: UnboundedSender<ToConn>) {
        let p = Player {
            id: id.to_owned(),
            name: id.to_owned(),
            net_id: NetId(self.next_net_id),
            correction: None,
            replicator: Replicator::default(),
            grids_known: BTreeMap::new(),
            wants_lod_tiles: false,
            wants_lod_sections: false,
            ride: None,
            out,
            body: PlayerBody {
                pos,
                ..PlayerBody::default()
            },
            yaw: 0.0,
            pitch: 0.0,
            fly_speed: 1.0,
            spawned: true,
            intents: VecDeque::new(),
            last_tick: None,
            sent: HashSet::new(),
            in_flight: 0,
            complete_at: None,
            view: self.view,
            mode: self.modes.default,
            inventory: Inventory::new(),
            inv_ack: 0,
            inv_dirty: false,
            return_to: None,
            mod_data: Vec::new(),
        };
        self.next_net_id += 1;
        let anchor = self.anchor_region;
        self.owner.insert(id.to_owned(), anchor);
        if let Some(r) = self.region_mut(anchor) {
            r.insert(p);
        }
    }

    /// Moves a player without simulation (tests of the partition).
    #[doc(hidden)]
    pub fn teleport_for_test(&mut self, id: &str, pos: DVec3) {
        if let Some(r) = self.player_region(id)
            && let Some(mut p) = r.player_mut(id)
        {
            p.body.pos = pos;
            p.ride = None;
        }
    }

    /// The block at `pos` in a live column (tests).
    #[doc(hidden)]
    #[must_use]
    pub fn block_at(&self, pos: BlockPos) -> Option<world::BlockStateId> {
        self.regions.iter().find_map(|r| r.map.get_block(pos))
    }

    /// Where a player is.
    #[must_use]
    pub fn player_pos(&self, id: &str) -> Option<DVec3> {
        let rid = self.owner.get(id)?;
        self.regions
            .iter()
            .find(|r| r.id == *rid)?
            .player(id)
            .map(|p| p.body.pos)
    }
}

/// Moving grids (capability `moving_grids`, ADR-0019, T4-03 part 2; see
/// [`crate::grids`]).
#[cfg(feature = "moving_grids")]
impl World {
    /// Turns grids on for this world: reads the dimension's grid store (its
    /// grids wake in the regions covering them from the next tick). The
    /// server calls it when the build requires `moving_grids`.
    pub fn enable_grids(&mut self, setup: crate::grids::GridSetup) -> Result<(), String> {
        let node =
            crate::grids::NodeGrids::open(setup, &self.dir, &self.dimension.1, &self.registry)?;
        self.grids = Some(node);
        Ok(())
    }

    /// Drops `count` test ships ([`sim::grids::ship_fixture`], 1,000 blocks
    /// each) above a player, ten to a row.
    fn drop_test_ships(&mut self, id: &str, count: u32) -> Result<(), String> {
        let at = self.player_pos(id).ok_or("not spawned")?;
        let registry = Arc::clone(&self.registry);
        let stone = registry
            .state_id("core:stone")
            .ok_or("this build has no core:stone")?;
        for i in 0..count.min(MAX_COMMAND_GRIDS) {
            let mut ship = sim::grids::ship_fixture(sim::grids::GridId(0), stone, &registry);
            ship.pose.position = at
                + DVec3::new(
                    f64::from(i % 10) * 28.0 - 12.0,
                    12.0,
                    f64::from(i / 10) * 12.0 - 20.0,
                );
            self.insert_grid(ship)?;
        }
        Ok(())
    }

    /// Adds a grid at its stored pose (assembly is T4-04; tools and tests
    /// build grids directly). A grid with id 0 gets a fresh id. It is placed
    /// into the region covering it at the next tick, or stays dormant.
    pub fn insert_grid(
        &mut self,
        mut grid: sim::grids::Grid,
    ) -> Result<sim::grids::GridId, String> {
        let Some(node) = self.grids.as_mut() else {
            return Err("this world does not run moving grids".into());
        };
        if grid.block_count() > node.setup.limits.max_blocks_per_grid {
            return Err(format!(
                "a grid holds at most {} blocks",
                node.setup.limits.max_blocks_per_grid
            ));
        }
        if grid.id().0 == 0 {
            grid = grid.with_id(sim::grids::GridId(node.next_id));
        }
        let id = grid.id();
        if node.owner.contains_key(&id) || node.dormant.contains_key(&id) {
            return Err(format!("grid {} exists already", id.0));
        }
        node.next_id = node.next_id.max(id.0 + 1);
        node.dormant.insert(id, grid);
        Ok(id)
    }

    /// Takes out every grid whose center of mass lies in one of `zones`
    /// (T4-07 approach zones), simulated or dormant, with the index of the
    /// zone. Called by the node between ticks, which puts them in the
    /// target dimension.
    pub fn take_grids_in(
        &mut self,
        zones: &[world::dimension::Transition],
    ) -> Vec<(sim::grids::Grid, usize)> {
        let mut out = Vec::new();
        let Some(node) = self.grids.as_mut() else {
            return out;
        };
        if zones.is_empty() {
            return out;
        }
        let zone_of = |com: DVec3| zones.iter().position(|z| z.contains(com.to_array()));
        for r in &mut self.regions {
            let Some(gw) = r.grids.as_mut() else {
                continue;
            };
            let leaving: Vec<(sim::grids::GridId, usize)> = gw
                .ids()
                .filter_map(|id| Some((id, zone_of(gw.center_of_mass(id)?)?)))
                .collect();
            for (id, k) in leaving {
                if let Some(g) = gw.remove(id) {
                    node.owner.remove(&id);
                    out.push((g, k));
                }
            }
        }
        let dormant: Vec<(sim::grids::GridId, usize)> = node
            .dormant
            .iter()
            .filter_map(|(&id, g)| Some((id, zone_of(crate::grids::center_of(g))?)))
            .collect();
        for (id, k) in dormant {
            if let Some(g) = node.dormant.remove(&id) {
                out.push((g, k));
            }
        }
        out
    }

    /// Every grid id of this world, sorted.
    #[must_use]
    pub fn grid_ids(&self) -> Vec<sim::grids::GridId> {
        let Some(node) = &self.grids else {
            return Vec::new();
        };
        let mut ids: Vec<_> = node
            .owner
            .keys()
            .chain(node.dormant.keys())
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The grid snapshot for the next tick, and for every player the
    /// records of grids that came into its view or changed, and the removal
    /// of those that left it (T4-05).
    #[cfg(feature = "moving_grids")]
    fn replicate_grids(&mut self) {
        self.snapshot_grids.clear();
        let Some(node) = &self.grids else {
            return;
        };
        let regions = &self.regions;
        let simulated = node.owner.iter().filter_map(|(id, rid)| {
            let gw = regions.iter().find(|r| r.id == *rid)?.grids.as_ref()?;
            let still = gw.state(*id) != Some(sim::grids::GridState::Active);
            Some((gw.grid(*id)?, still))
        });
        let dormant = node.dormant.values().map(|g| (g, true));
        let mut grids: BTreeMap<u64, (&sim::grids::Grid, DVec3)> = BTreeMap::new();
        for (g, still) in simulated.chain(dormant) {
            let center = crate::grids::center_of(g);
            grids.insert(g.id().0, (g, center));
            self.snapshot_grids.push(crate::region::GridSnapshot {
                id: g.id().0,
                position: g.pose.position,
                rotation: g.pose.rotation,
                center,
                still,
            });
        }
        self.snapshot_grids.sort_unstable_by_key(|g| g.id);

        let dimension = self.dimension.0;
        // Each record is encoded at most once a tick.
        let mut records: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut wanted: Vec<(RegionId, String, Vec<u64>, Vec<u64>)> = Vec::new();
        for r in regions {
            for name in r.player_ids() {
                let Some(p) = r.player(name).filter(|p| p.spawned) else {
                    continue;
                };
                let range = f64::from(p.view * 16);
                let near = |c: DVec3| {
                    let d = c - p.body.pos;
                    libm::hypot(d.x, d.z) <= range
                };
                let send: Vec<u64> = grids
                    .iter()
                    .filter(|(id, (g, c))| near(*c) && p.grids_known.get(id) != Some(&g.revision()))
                    .map(|(&id, _)| id)
                    .collect();
                let drop: Vec<u64> = p
                    .grids_known
                    .keys()
                    .filter(|id| !grids.get(id).is_some_and(|(_, c)| near(*c)))
                    .copied()
                    .collect();
                for id in &send {
                    records.entry(*id).or_insert_with(|| {
                        let mut bytes = Vec::new();
                        grids[id].0.encode(&mut bytes);
                        bytes
                    });
                }
                if !send.is_empty() || !drop.is_empty() {
                    wanted.push((r.id, name.to_owned(), send, drop));
                }
            }
        }
        let revisions: BTreeMap<u64, u64> = grids
            .iter()
            .map(|(&id, (g, _))| (id, g.revision()))
            .collect();
        for (rid, name, send, drop) in wanted {
            let Some(r) = self.regions.iter_mut().find(|r| r.id == rid) else {
                continue;
            };
            let Some(mut p) = r.player_mut(&name) else {
                continue;
            };
            for id in drop {
                p.grids_known.remove(&id);
                let _ = p
                    .out
                    .send(ToConn::Event(ServerEvent::GridRemoved { dimension, id }));
            }
            for id in send {
                p.grids_known.insert(id, revisions[&id]);
                let record = &records[&id];
                // A grid too large for one event is left out (and not
                // tried again until it changes).
                if record.len() <= protocol::MAX_GRID_RECORD {
                    let _ = p.out.send(ToConn::Event(ServerEvent::Grid {
                        dimension,
                        id,
                        record: record.clone(),
                    }));
                }
            }
        }
    }

    /// The block in a live column, or `None` if it is not loaded (air
    /// outside the world's height), with the region that holds it.
    fn live_block(&self, pos: BlockPos) -> Option<(Option<RegionId>, world::BlockStateId)> {
        if self.bounds.section_index(pos.y.div_euclid(16)).is_none() {
            return Some((None, world::BlockStateId::AIR));
        }
        let column = ColumnPos::of_block(pos);
        let r = self
            .regions
            .iter()
            .find(|r| r.map.column(column).is_some())?;
        Some((Some(r.id), r.map.get_block(pos)?))
    }

    /// Writes a block of a live column outside the tick and queues its
    /// change for the players.
    fn write_native(&mut self, rid: RegionId, pos: BlockPos, state: world::BlockStateId) {
        let Some(r) = self.regions.iter_mut().find(|r| r.id == rid) else {
            return;
        };
        if r.map.set_block(pos, state).is_ok() {
            self.native_changes.push((
                rid,
                ColumnPos::of_block(pos),
                BlockChange {
                    pos: pos.into(),
                    state: state.0,
                },
            ));
        }
    }

    /// Assembles the blocks connected to `seed` into a grid (T4-04): face
    /// neighbours that are not air or fluid and that `glue` accepts, at most
    /// `max_blocks_per_grid`. The blocks leave the world in the same step;
    /// the grid starts where they stood, at rest. All of them must be loaded.
    pub fn assemble_grid(
        &mut self,
        seed: BlockPos,
        glue: &dyn Fn(world::BlockStateId) -> bool,
    ) -> Result<sim::grids::GridId, String> {
        let Some(node) = &self.grids else {
            return Err("this world does not run moving grids".into());
        };
        let max = node.setup.limits.max_blocks_per_grid;
        let cells = sim::grids::assembly::flood_fill(
            seed,
            max,
            &self.registry,
            |p| self.live_block(p).map(|(_, s)| s),
            glue,
        )
        .map_err(|e| e.to_string())?;
        let grid = sim::grids::assembly::build_grid(seed, &cells, &self.registry, max)
            .map_err(|e| e.to_string())?;
        let id = self.insert_grid(grid)?;
        for (pos, _) in cells {
            if let Some((Some(rid), _)) = self.live_block(pos) {
                self.write_native(rid, pos, world::BlockStateId::AIR);
            }
        }
        Ok(id)
    }

    /// Takes a grid apart into the world (T4-04): its rotation snaps to the
    /// nearest of the 24 axis-aligned ones and its position to the blocks.
    /// Refused, changing nothing, if a target cell is outside the world's
    /// height, not loaded, or holds something other than air or a fluid.
    pub fn disassemble_grid(&mut self, id: sim::grids::GridId) -> Result<(), String> {
        let cells = {
            let grid = self.grid(id).ok_or("no such grid")?;
            sim::grids::assembly::disassembly_cells(grid)
        };
        let mut targets = Vec::with_capacity(cells.len());
        for &(pos, state) in &cells {
            match self.live_block(pos) {
                Some((Some(rid), old))
                    if old == world::BlockStateId::AIR || self.registry.physics(old).fluid =>
                {
                    targets.push((rid, pos, state));
                }
                Some((None, _)) => return Err(format!("{pos:?} is outside the world")),
                Some(_) => return Err(format!("{pos:?} is occupied")),
                None => return Err(format!("{pos:?} is not loaded")),
            }
        }
        self.remove_grid(id);
        for (rid, pos, state) in targets {
            self.write_native(rid, pos, state);
        }
        Ok(())
    }

    /// A grid, simulated or dormant.
    #[must_use]
    pub fn grid(&self, id: sim::grids::GridId) -> Option<&sim::grids::Grid> {
        let node = self.grids.as_ref()?;
        if let Some(g) = node.dormant.get(&id) {
            return Some(g);
        }
        let rid = node.owner.get(&id)?;
        self.regions
            .iter()
            .find(|r| r.id == *rid)?
            .grids
            .as_ref()?
            .grid(id)
    }

    /// Removes a grid and its blocks; returns it.
    pub fn remove_grid(&mut self, id: sim::grids::GridId) -> Option<sim::grids::Grid> {
        let node = self.grids.as_mut()?;
        if let Some(g) = node.dormant.remove(&id) {
            return Some(g);
        }
        let rid = node.owner.remove(&id)?;
        self.regions
            .iter_mut()
            .find(|r| r.id == rid)?
            .grids
            .as_mut()?
            .remove(id)
    }

    /// Sets a block of a grid, in its local coordinates (T4-04). Removing a
    /// block splits the grid if it falls apart: the returned ids are the new
    /// grids (the largest part keeps `id`). A grid left empty is removed.
    pub fn set_grid_block(
        &mut self,
        id: sim::grids::GridId,
        local: BlockPos,
        state: world::BlockStateId,
    ) -> Result<Vec<sim::grids::GridId>, String> {
        if !self.registry.contains(state) {
            return Err(format!("unknown block state {}", state.0));
        }
        let registry = Arc::clone(&self.registry);
        let grid = self.grid_mut(id).ok_or("no such grid")?;
        grid.set_block(local, state, &registry)
            .map_err(|e| e.to_string())?;
        if state != world::BlockStateId::AIR {
            return Ok(Vec::new());
        }
        let parts =
            sim::grids::assembly::split(grid, &[local], &registry).map_err(|e| e.to_string())?;
        if grid.block_count() == 0 {
            self.remove_grid(id);
        }
        parts.into_iter().map(|g| self.insert_grid(g)).collect()
    }

    fn grid_mut(&mut self, id: sim::grids::GridId) -> Option<&mut sim::grids::Grid> {
        let node = self.grids.as_mut()?;
        if node.dormant.contains_key(&id) {
            return node.dormant.get_mut(&id);
        }
        let rid = *node.owner.get(&id)?;
        self.regions
            .iter_mut()
            .find(|r| r.id == rid)?
            .grids
            .as_mut()?
            .grid_mut(id)
    }

    /// Where a grid is and how it is simulated.
    #[must_use]
    pub fn grid_info(&self, id: sim::grids::GridId) -> Option<crate::grids::GridInfo> {
        let node = self.grids.as_ref()?;
        if let Some(g) = node.dormant.get(&id) {
            return Some(crate::grids::GridInfo {
                pose: g.pose,
                velocity: g.velocity,
                state: None,
                region: None,
                blocks: g.block_count(),
            });
        }
        let rid = *node.owner.get(&id)?;
        let gw = self.regions.iter().find(|r| r.id == rid)?.grids.as_ref()?;
        let g = gw.grid(id)?;
        Some(crate::grids::GridInfo {
            pose: g.pose,
            velocity: g.velocity,
            state: gw.state(id),
            region: Some(rid),
            blocks: g.block_count(),
        })
    }

    /// Queues a force at a local point of a simulated grid for the next tick
    /// (the native force API; mods get it with T4-04). Returns `false` for a
    /// dormant or unknown grid.
    pub fn apply_grid_force(
        &mut self,
        id: sim::grids::GridId,
        local: glam::Vec3,
        force: glam::Vec3,
    ) -> bool {
        self.grid_world_of(id)
            .map(|gw| gw.apply_force(id, local, force))
            .is_some()
    }

    /// Queues a torque (world axes) on a simulated grid for the next tick.
    pub fn apply_grid_torque(&mut self, id: sim::grids::GridId, torque: glam::Vec3) -> bool {
        self.grid_world_of(id)
            .map(|gw| gw.apply_torque(id, torque))
            .is_some()
    }

    /// The slowest region's grid physics time of the last tick, ms.
    #[must_use]
    pub fn grid_ms(&self) -> f64 {
        self.regions
            .iter()
            .map(|r| r.out.grid_ms)
            .fold(0.0, f64::max)
    }

    fn grid_world_of(&mut self, id: sim::grids::GridId) -> Option<&mut sim::grids::GridWorld> {
        let rid = *self.grids.as_ref()?.owner.get(&id)?;
        self.regions
            .iter_mut()
            .find(|r| r.id == rid)?
            .grids
            .as_mut()
    }

    /// Grids near a player of their region occupy their swept bounds plus
    /// 2 columns in the partition (ADR-0019 "Crossing region borders").
    fn grid_members(&self, members: &mut Vec<Member>) {
        if self.grids.is_none() {
            return;
        }
        let reach = f64::from(self.view * 16);
        for r in &self.regions {
            let Some(gw) = r.grids.as_ref() else {
                continue;
            };
            let players: Vec<DVec3> = r
                .player_ids()
                .filter_map(|id| r.player(id))
                .map(|p| p.body.pos)
                .collect();
            for id in gw.ids() {
                let (Some(com), Some((lo, hi))) = (gw.center_of_mass(id), gw.swept_bounds(id, 0.0))
                else {
                    continue;
                };
                let near = players
                    .iter()
                    .any(|p| (p.x - com.x).abs().max((p.z - com.z).abs()) <= reach);
                if !near {
                    continue;
                }
                let (column, radius) = crate::grids::occupied(lo, hi);
                members.push(Member {
                    key: format!("{}{}", crate::grids::GRID_KEY, id.0),
                    column,
                    radius,
                    region: Some(r.id),
                });
            }
        }
    }

    /// Grids follow the territories (between ticks, after the partition):
    /// into the region covering their center of mass, or dormant outside
    /// every territory or when that region is full. A handoff keeps pose and
    /// velocity (the grid's own `f64` pose; each region's Rapier world has
    /// its own origin).
    fn relocate_grids(&mut self) {
        let Some(node) = self.grids.as_mut() else {
            return;
        };
        let mut moves: Vec<(RegionId, sim::grids::GridId, Option<RegionId>)> = Vec::new();
        for r in &self.regions {
            let Some(gw) = r.grids.as_ref() else {
                continue;
            };
            for id in gw.ids() {
                let Some(com) = gw.center_of_mass(id) else {
                    continue;
                };
                let to = self
                    .coverage
                    .get(&crate::grids::column_of(com))
                    .map(|e| e.0);
                if to != Some(r.id) {
                    moves.push((r.id, id, to));
                }
            }
        }
        let mut placing: Vec<(sim::grids::Grid, Option<RegionId>)> = Vec::new();
        for (from, id, to) in moves {
            let grid = self
                .regions
                .iter_mut()
                .find(|r| r.id == from)
                .and_then(|r| r.grids.as_mut())
                .and_then(|gw| gw.remove(id));
            node.owner.remove(&id);
            if let Some(grid) = grid {
                placing.push((grid, to));
            }
        }
        // Dormant grids inside a territory wake.
        let waking: Vec<(sim::grids::GridId, RegionId)> = node
            .dormant
            .iter()
            .filter_map(|(&id, g)| {
                self.coverage
                    .get(&crate::grids::column_of(crate::grids::center_of(g)))
                    .map(|e| (id, e.0))
            })
            .collect();
        for (id, to) in waking {
            if let Some(g) = node.dormant.remove(&id) {
                placing.push((g, Some(to)));
            }
        }
        for (grid, to) in placing {
            let id = grid.id();
            let region = to.and_then(|to| self.regions.iter_mut().find(|r| r.id == to));
            let Some(region) = region else {
                node.dormant.insert(id, grid);
                continue;
            };
            let gw = region
                .grids
                .get_or_insert_with(|| node.world_at(grid.pose.position, &self.registry));
            if gw.can_insert(&grid).is_err() {
                // The region is at `max_grids`: stored until there is room.
                node.dormant.insert(id, grid);
                continue;
            }
            match gw.insert(grid) {
                Ok(()) => {
                    node.owner.insert(id, region.id);
                }
                Err(e) => eprintln!("server: grid {}: {e}", id.0),
            }
        }
    }

    /// Writes the grid store of this dimension: every grid, simulated or
    /// dormant.
    fn save_grids(&self) {
        let Some(node) = &self.grids else {
            return;
        };
        let simulated = self
            .regions
            .iter()
            .filter_map(|r| r.grids.as_ref())
            .flat_map(|gw| gw.ids().filter_map(move |id| gw.grid(id)));
        if let Err(e) = crate::grids::save(
            &node.store,
            node.dormant.values().chain(simulated),
            &self.registry,
        ) {
            eprintln!("server: saving grids to {}: {e}", node.store.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::columns_by_distance;

    #[test]
    fn ahead_rings_centre_on_each_player_once() {
        let mut a = Ahead {
            radius: 40,
            ..Ahead::default()
        };
        a.centre(ColumnPos { x: 0, z: 0 });
        let spawn_rings = a.footprints.len();
        assert_eq!(a.footprints.front().map(|f| f.0), Some((0, 0)));
        // The same footprint again: nothing new.
        a.centre(ColumnPos { x: 15, z: 3 });
        assert_eq!(a.footprints.len(), spawn_rings);
        // A player far away: their own footprint comes first, then their
        // rings, then what was left of the spawn's.
        let far = ColumnPos { x: 1000, z: -500 };
        a.centre(far);
        let fp = (far.x.div_euclid(16), far.z.div_euclid(16));
        assert_eq!(a.footprints.front().map(|f| f.0), Some(fp));
        assert_eq!(
            a.footprints.back().map(|f| f.1),
            Some(ColumnPos { x: 0, z: 0 })
        );
        // A player next to the spawn: only footprints not listed yet.
        a.centre(ColumnPos { x: 40, z: 0 });
        let all: Vec<(i32, i32)> = a.footprints.iter().map(|f| f.0).collect();
        let unique: HashSet<(i32, i32)> = all.iter().copied().collect();
        assert_eq!(all.len(), unique.len(), "each footprint once");
        // Off: nothing is listed.
        let mut off = Ahead::default();
        off.centre(ColumnPos { x: 0, z: 0 });
        assert!(off.footprints.is_empty());
    }

    #[test]
    fn columns_come_nearest_first() {
        let c = ColumnPos { x: 10, z: -4 };
        let list = columns_by_distance(c, 3);
        assert_eq!(list.len(), 49);
        assert_eq!(list[0], c);
        // The 3×3 around the center comes before anything farther.
        let first9: HashSet<_> = list[..9].iter().copied().collect();
        for dx in -1..=1 {
            for dz in -1..=1 {
                assert!(first9.contains(&ColumnPos {
                    x: c.x + dx,
                    z: c.z + dz
                }));
            }
        }
        let d = |p: &ColumnPos| (p.x - c.x).pow(2) + (p.z - c.z).pow(2);
        assert!(list.windows(2).all(|w| d(&w[0]) <= d(&w[1])));
    }
}
