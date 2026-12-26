//! A game session: the world, the player, edits and saving. Single-player
//! generates and saves locally; on a server (T2-02) columns come from the
//! network and the player's intents go to the server, which runs the same
//! physics. No window or GPU here, so the whole play loop runs in tests; the
//! app feeds input and draws what this reports.
//!
//! Timing: [`Session::update`] once per frame (loading, relighting, saving),
//! [`Session::fixed_tick`] at 20 TPS (physics).

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_core::jobs::JobPool;
use glam::{DVec3, IVec3};
use light::{SectionLight, WorldLight, WorldLightError};
use mesh::PackedBatch;
use sim::grids::ride;
use sim::inventory::{Action, GameMode, Inventory, ItemStack};
use sim::physics::{MapBlocks, PhysicsConfig, PlayerBody, PlayerInput, interpolate, step};
use sim::raycast::RayHit;
use world::coords::{BlockPos, SectionPos};
use world::map::DirtyKind;
use world::storage::StorageError;
use world::{BlockStateId, Column, ColumnPos, ModSet, Registry, WorldBounds, WorldMap};
use worldgen::{GenContext, Pipeline, WorldgenConfig};

use netcode::input::{apply_fly_steps, corrected, frame_hash, intent, physics_input};
use protocol::{Correction, InputDatagram, Intent};

use crate::edit::{BatchSync, Editor, Placer, dig, pick, place};
use crate::grids::ClientGrids;
use crate::loading::{LoadConfig, Loader, LoaderCost, Viewer};
use crate::others::{OtherEntity, Others};
use crate::remote::{ConnectOptions, Focus, Remote, RemoteError, RemoteEvent};

/// Columns around a headless player that are kept (physics needs them).
const HEADLESS_RADIUS: i32 = 2;
use crate::worlds::{WorldInfo, WorldsError, now};

/// How a session is set up.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The mods of the build (ADR-0017); the embedded server runs the same.
    pub mods: ModSet,
    /// Full-data render distance in chunks.
    pub radius: i32,
    /// Worker threads.
    pub threads: usize,
    /// Vertical bounds of the dimension.
    pub bounds: WorldBounds,
    /// Autosave interval.
    pub autosave: Duration,
    /// Sections relit per frame at most (deferred light).
    pub light_sections_per_frame: usize,
    /// No light, meshes or loader: columns near the player go straight into
    /// the map, the rest are dropped on arrival (headless bots, T2-05).
    pub headless: bool,
    /// The voxel far view (T1-59): squares drawn from voxel sections over
    /// the height tiles. The embedded server generates the rings ahead only
    /// when it is on; a headless session never asks for them.
    pub voxel_lod: bool,
    /// Network runtime shared with other sessions (bots); `None`: a private one.
    pub runtime: Option<tokio::runtime::Handle>,
    /// The player's name in single-player (offline identity; its ID names
    /// the player file of the embedded server).
    pub player_name: String,
    /// The far-LOD disk cache (T1-60): where server worlds keep theirs (a
    /// single-player world keeps it in its folder) and the size limit per
    /// world. `None` (the default, tests and bots): no cache.
    pub far_cache: Option<(PathBuf, u64)>,
    /// The manifest hash of the server mods in [`Self::mods`], if they were
    /// synced (T3-07).
    pub server_mods: Option<[u8; 32]>,
}

impl SessionConfig {
    /// Defaults for a build's mods.
    #[must_use]
    pub fn new(mods: ModSet) -> Self {
        Self {
            mods,
            radius: 12,
            threads: 3,
            bounds: WorldBounds::default(),
            autosave: Duration::from_secs(30),
            light_sections_per_frame: 2,
            headless: false,
            voxel_lod: true,
            runtime: None,
            player_name: "Player".into(),
            far_cache: None,
            server_mods: None,
        }
    }
}

/// Session errors.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// Mod data could not be read.
    #[error("mod data: {0}")]
    Data(String),
    /// The save could not be read or written.
    #[error("save: {0}")]
    Storage(#[from] StorageError),
    /// `world.toml`.
    #[error(transparent)]
    World(#[from] WorldsError),
    /// Joining a server failed.
    #[error("{0}")]
    Join(#[from] RemoteError),
    /// The server ended the session.
    #[error("{0}")]
    Disconnected(String),
}

/// Where the last [`Session::update`] spent its time (T1-25 spike
/// attribution). Filled on every call; reading it costs nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UpdateCost {
    /// The whole call.
    pub total: Duration,
    /// Receiving from the server and the loader tick together.
    pub loader: Duration,
    /// Receiving from the server (part of `loader`): polling the link,
    /// applying datagrams, columns, block changes and edit answers, and
    /// reconciling corrections. (Before T2-08 this was reading saved columns.)
    pub source: Duration,
    /// Columns handed to the loader this call.
    pub source_calls: u32,
    /// Relighting edited sections.
    pub light: Duration,
    /// Edited-column bookkeeping.
    pub saves: Duration,
    /// Columns that left the map.
    pub unloaded: u32,
    /// The autosave request, if it ran in this call (zero otherwise; the
    /// embedded server saves on its own thread).
    pub autosave: Duration,
    /// Inside the loader tick (T1-26).
    pub loader_detail: LoaderCost,
    /// The far view: rings, requests, handing tiles to the meshing workers
    /// and collecting meshes (T1-60).
    pub far: Duration,
}

/// Where the last [`Session::fixed_tick`] spent its time (T1-26).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TickCost {
    /// The player's physics step against the loaded map.
    pub physics: Duration,
    /// Prediction history and sending the input datagram.
    pub send: Duration,
}

/// Intents repeated in each input datagram against loss.
const INTENT_COPIES: usize = 3;
/// Predicted ticks kept for replay after a correction (6.4 s).
const PREDICTION_HISTORY: usize = 128;
/// A correction moving the player farther than this (blocks) is applied at
/// once (a teleport); smaller ones are smoothed out.
const SNAP_DISTANCE: f64 = 2.0;
/// Time constant of the correction smoothing.
const SMOOTHING: Duration = Duration::from_millis(100);
/// Block changes buffered for a column that has not arrived yet.
const LATE_CHANGES_PER_COLUMN: usize = 4096;

/// One predicted tick: the intent sent and the state after it.
struct Predicted {
    intent: Intent,
    /// In the coordinates of `frame`.
    after: PlayerBody,
    fly_after: f64,
    /// The grid ridden (0: the world).
    frame: u64,
}

/// The local player aboard a moving grid (T4-05): its body in grid
/// coordinates after the last two ticks. The server decides when this
/// starts and ends.
#[derive(Clone, Copy, Debug)]
struct Riding {
    grid: u64,
    prev: PlayerBody,
    body: PlayerBody,
}

/// Reconciliation counters (tests, debug overlay).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetStats {
    /// Corrections that changed the predicted state.
    pub corrections: u64,
    /// The largest correction, in blocks (before smoothing).
    pub max_correction: f64,
    /// The visual offset still being smoothed out, in blocks.
    pub offset: f64,
    /// Other entities known.
    pub others: usize,
    /// UDP payload bytes received and sent so far.
    pub bytes: (u64, u64),
    /// UDP datagrams received and sent so far.
    pub datagrams: (u64, u64),
    /// Own edits the server refused (rolled back).
    pub rejected_edits: u64,
    /// Own edits still waiting for the server's answer.
    pub pending_edits: usize,
    /// Columns received.
    pub columns: u64,
}

/// A server session's state.
struct Link {
    remote: Remote,
    /// Columns received and not yet taken by the loader (or unloaded by it
    /// while the server still keeps them for us).
    incoming: HashMap<ColumnPos, Column>,
    /// Columns the server forgot while they were in the map: dropped when
    /// the loader unloads them.
    forgotten: HashSet<ColumnPos>,
    tick: u32,
    recent: VecDeque<Intent>,
    fly_steps: i32,
    ended: Option<String>,
    history: VecDeque<Predicted>,
    last_correction: Option<u32>,
    /// Drawn position minus simulated position, decaying to zero.
    offset: DVec3,
    last_frame: Instant,
    others: Others,
    grids: ClientGrids,
    stats: NetStats,
    next_seq: u32,
    /// Our edits waiting for the server's answer.
    pending: HashMap<u32, BlockPos>,
    /// For cells with pending edits: the server's state and how many of our
    /// edits there are unanswered.
    shadow: HashMap<BlockPos, (BlockStateId, u32)>,
    /// Changes for columns that have not arrived yet.
    late: HashMap<ColumnPos, Vec<(BlockPos, BlockStateId)>>,
    /// Headless: the columns to decode (around the player).
    focus: Option<Arc<Focus>>,
    /// Headless: columns received outside the focus, still compressed.
    packed: HashMap<ColumnPos, protocol::ColumnPayload>,
    /// The newest intent tick the server has applied.
    acked_tick: Option<u32>,
    /// Our edits and inventory changes the server's inventory does not
    /// include yet, oldest first, with what each does to the inventory
    /// (T1-58): replayed on top of every inventory the server sends.
    inv_pending: VecDeque<(u32, Option<Action>)>,
}

/// A running game: a client of a dedicated server, or of the server
/// embedded in this process for single-player (one code path, T2-08).
pub struct Session {
    registry: Arc<Registry>,
    info: WorldInfo,
    link: Box<Link>,
    /// Single-player: the embedded server and the world folder.
    embedded: Option<(crate::embedded::EmbeddedServer, PathBuf)>,
    map: WorldMap,
    light: WorldLight,
    loader: Loader,
    editor: Editor,
    /// The relight error last logged, until the queue empties (T1-70).
    light_error: Option<WorldLightError>,
    sync: BatchSync,
    pool: Option<JobPool>,
    physics: PhysicsConfig,
    /// The movement profile before a dimension's gravity scale.
    base_physics: PhysicsConfig,
    /// Player gravity scale of each dimension, by protocol index.
    gravity_scales: Vec<f64>,
    /// The dimension the player is in (index in the build's sorted list).
    dimension: u8,
    /// Dimension changes so far.
    travels: u32,
    swim: Vec<BlockStateId>,
    /// Set while the player rides a grid; `body` is then its place in
    /// the world.
    ride: Option<Riding>,
    body: PlayerBody,
    prev: PlayerBody,
    yaw: f64,
    pitch: f64,
    fly_speed: f64,
    spawned: bool,
    unsaved: HashSet<ColumnPos>,
    dirty: Vec<SectionPos>,
    unloaded: Vec<Column>,
    /// Columns unloaded since the last `render_updates` (their GPU light goes).
    gone: Vec<ColumnPos>,
    /// Biome tints of the build's generator, by biome index (T1-46).
    tint_palette: crate::tints::TintPalette,
    /// The palette not in use: the biomes' or the single default one
    /// (T1-56, the "Biome colors" setting).
    other_palette: crate::tints::TintPalette,
    biome_colors: bool,
    /// Columns whose biome tints were handed to the renderer, and whether
    /// all their neighbours were there (else blended again when one comes).
    tinted: HashMap<ColumnPos, bool>,
    /// Scratch lists of [`Self::tint_updates`] (no allocation per frame).
    tint_new: Vec<ColumnPos>,
    tint_redo: Vec<ColumnPos>,
    /// Sections whose new light is not uploaded yet (T1-50: carried over
    /// when the upload budget runs out).
    light_pending: HashSet<SectionPos>,
    /// Scratch: pending light sections nearest first.
    light_order: Vec<SectionPos>,
    /// GPU upload bytes per [`Self::render_updates`] call (T1-50; `None`
    /// = everything at once).
    upload_budget: Option<usize>,
    last_save: Instant,
    config: SessionConfig,
    cost: UpdateCost,
    tick_cost: TickCost,
    /// Far LOD height tiles (T1-28).
    far: crate::far::FarView,
    /// Far LOD voxel sections, square by square (T1-59).
    voxel: crate::voxel::VoxelView,
    /// The far-LOD disk cache folder of this world (T1-60), if any.
    far_cache_root: Option<PathBuf>,
    /// Zoom (T1-33): how many levels finer far tiles ahead are, and the
    /// cone's half angle.
    zoom_levels: u8,
    zoom_half_angle: f64,
    /// Hold to dig (T1-38).
    digging: crate::digging::Digging,
    /// Game mode (T1-58), as the server last said.
    mode: GameMode,
    /// The server's last inventory.
    server_inventory: Inventory,
    /// The predicted inventory: the server's plus our pending changes.
    inventory: Inventory,
}

impl Session {
    /// Opens the world in `dir` (created with [`crate::worlds::create`]).
    pub fn open(dir: &Path, config: SessionConfig) -> Result<Self, SessionError> {
        let info = WorldInfo::load(dir)?;
        let name = config.player_name.clone();
        let (server, addr) = crate::embedded::start(dir, &info, &config)?;
        let mut session = Self::connect(addr, &name, config)?;
        session.info = info;
        session.embedded = Some((server, dir.to_owned()));
        session.use_far_cache(dir.join("lod_cache"));
        Ok(session)
    }

    /// Joins the server at `addr` as `name` (offline mode; development and
    /// private tests only, `docs/legal.md` rule 7).
    pub fn connect(
        addr: SocketAddr,
        name: &str,
        config: SessionConfig,
    ) -> Result<Self, SessionError> {
        let data = ModData::load(&config.mods)?;
        let focus = config
            .headless
            .then(|| Arc::new(Focus::new(HEADLESS_RADIUS)));
        let remote = Remote::connect_with(
            addr,
            name,
            Arc::clone(&data.registry),
            ConnectOptions {
                runtime: config.runtime.clone(),
                focus: focus.clone(),
                server_mods: config.server_mods,
            },
        )?;
        if let Some(f) = &focus {
            f.set(ColumnPos {
                x: (remote.spawn.position[0] / 16.0).floor() as i32,
                z: (remote.spawn.position[2] / 16.0).floor() as i32,
            });
        }
        let spawn = remote.spawn.clone();
        let info = WorldInfo {
            name: remote.welcome.server_name.clone(),
            seed: 0,
            generator: "server".into(),
            created: 0,
            last_played: now(),
            player: crate::worlds::PlayerSave {
                pos: Some(spawn.position),
                yaw: f64::from(spawn.yaw),
                pitch: f64::from(spawn.pitch),
                flying: spawn.flying,
                fly_speed: spawn.fly_speed,
            },
            build: None,
            game_mode: None,
        };
        // The server streams 2 columns beyond what the client renders (light
        // and meshing of the border need them). The settings keep the render
        // distance ≥ 8 (PRD §14).
        let radius = config.radius.min(i32::from(spawn.view_distance) - 2).max(1);
        let link = Link {
            remote,
            incoming: HashMap::new(),
            forgotten: HashSet::new(),
            tick: 0,
            recent: VecDeque::new(),
            fly_steps: 0,
            ended: None,
            history: VecDeque::new(),
            last_correction: None,
            offset: DVec3::ZERO,
            last_frame: Instant::now(),
            others: Others::default(),
            grids: ClientGrids::default(),
            stats: NetStats::default(),
            next_seq: 1,
            pending: HashMap::new(),
            shadow: HashMap::new(),
            late: HashMap::new(),
            focus,
            packed: HashMap::new(),
            acked_tick: None,
            inv_pending: VecDeque::new(),
        };
        Self::build(
            data,
            info,
            Box::new(link),
            spawn.bounds(),
            radius,
            false,
            config,
        )
    }

    fn build(
        data: ModData,
        info: WorldInfo,
        link: Box<Link>,
        bounds: WorldBounds,
        radius: i32,
        generate: bool,
        config: SessionConfig,
    ) -> Result<Self, SessionError> {
        let data_err = |e: &dyn std::fmt::Display| SessionError::Data(e.to_string());
        let ModData {
            registry,
            gen_config,
            base_physics,
            gravity_scales,
            swim,
        } = data;
        let dimension = link.remote.spawn.dimension;
        let physics = base_physics.clone().with_gravity_scale(
            gravity_scales
                .get(usize::from(dimension))
                .copied()
                .unwrap_or(1.0),
        );
        let tint_palette = crate::tints::TintPalette::from_config(&gen_config);
        let ctx = Arc::new(GenContext::new(info.seed, gen_config, bounds));
        let mut loader = Loader::new(
            LoadConfig {
                radius,
                generate,
                ..LoadConfig::default()
            },
            Arc::clone(&registry),
            Arc::new(Pipeline::overworld()),
            ctx,
        );
        loader.track_mesh_changes();
        loader.track_unloads();
        let map = WorldMap::new(Arc::clone(&registry), bounds);
        let mut light = WorldLight::new();
        light.track_changes();
        let pool = if config.headless {
            None
        } else {
            Some(
                JobPool::with_low_priority_workers(config.threads.max(1))
                    .map_err(|e| data_err(&e))?,
            )
        };
        let editor = if config.headless {
            Editor::headless(&map)
        } else {
            Editor::new(&map)
        };
        let (spawned, body) = match info.player.pos {
            Some(p) => (
                true,
                PlayerBody {
                    pos: DVec3::from_array(p),
                    flying: info.player.flying,
                    ..PlayerBody::default()
                },
            ),
            // The spawn height is known once the spawn column is generated.
            None => (
                false,
                PlayerBody {
                    pos: DVec3::new(8.5, 100.0, 8.5),
                    ..PlayerBody::default()
                },
            ),
        };
        let mut session = Self {
            registry,
            link,
            embedded: None,
            yaw: info.player.yaw,
            fly_speed: if info.player.fly_speed > 0.0 {
                info.player.fly_speed
            } else {
                1.0
            },
            pitch: info.player.pitch,
            info,
            map,
            light,
            loader,
            editor,
            light_error: None,
            sync: BatchSync::new(),
            pool,
            physics,
            base_physics,
            gravity_scales,
            dimension,
            travels: 0,
            swim,
            ride: None,
            body,
            prev: body,
            spawned,
            unsaved: HashSet::new(),
            dirty: Vec::new(),
            unloaded: Vec::new(),
            gone: Vec::new(),
            tint_palette,
            other_palette: crate::tints::TintPalette::default(),
            biome_colors: true,
            tinted: HashMap::new(),
            tint_new: Vec::new(),
            tint_redo: Vec::new(),
            light_pending: HashSet::new(),
            light_order: Vec::new(),
            upload_budget: None,
            last_save: Instant::now(),
            config,
            cost: UpdateCost::default(),
            tick_cost: TickCost::default(),
            far: crate::far::FarView::new(radius),
            voxel: crate::voxel::VoxelView::new(radius),
            far_cache_root: None,
            zoom_levels: 0,
            zoom_half_angle: 0.0,
            digging: crate::digging::Digging::new(),
            mode: GameMode::Survival,
            server_inventory: Inventory::new(),
            inventory: Inventory::new(),
        };
        session.voxel.set_bounds(bounds);
        let registry: &Registry = &session.registry;
        let opaque: Vec<bool> = (0..registry.len())
            .map(|i| u16::try_from(i).is_ok_and(|i| registry.props(BlockStateId(i)).opaque))
            .collect();
        session.voxel.set_opaque(opaque);
        session.request_view();
        Ok(session)
    }

    /// The render distance in chunks: what the settings asked for, within
    /// what the server streams (its view distance − 2).
    #[must_use]
    pub fn render_distance(&self) -> i32 {
        self.loader.radius()
    }

    /// The largest render distance this server allows, in chunks.
    #[must_use]
    pub fn max_render_distance(&self) -> i32 {
        (i32::from(self.link.remote.spawn.view_distance) - 2).max(1)
    }

    /// Changes the render distance in a running world (T1-30): the loader
    /// loads or unloads columns from the next update, the far view moves
    /// its inner edge, and the server streams the new radius.
    pub fn set_render_distance(&mut self, chunks: i32) {
        let radius = chunks.min(self.max_render_distance()).max(1);
        if radius == self.loader.radius() {
            return;
        }
        self.loader.set_radius(radius);
        self.far.set_inner(radius);
        self.voxel.set_inner(radius);
        self.request_view();
    }

    /// Tells the server the radius to stream: the render distance + 2 (the
    /// border columns that light and meshing need).
    fn request_view(&self) {
        let columns = (self.loader.radius() + 2).clamp(2, i32::from(u8::MAX));
        self.link
            .remote
            .send_event(protocol::ClientEvent::ViewDistance {
                columns: u8::try_from(columns).unwrap_or(u8::MAX),
            });
    }

    /// The block registry.
    #[must_use]
    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    /// The world map.
    #[must_use]
    pub fn map(&self) -> &WorldMap {
        &self.map
    }

    /// The loader (meshes, visibility, readiness).
    #[must_use]
    pub fn loader(&self) -> &Loader {
        &self.loader
    }

    /// World metadata.
    #[must_use]
    pub fn info(&self) -> &WorldInfo {
        &self.info
    }

    /// Movement config from the datapack.
    #[must_use]
    pub fn physics(&self) -> &PhysicsConfig {
        &self.physics
    }

    /// The dimension the player is in: its index in the build's dimensions
    /// sorted by id (T4-02).
    #[must_use]
    pub fn dimension(&self) -> u8 {
        self.dimension
    }

    /// How many times the player changed dimension in this session.
    #[must_use]
    pub fn travels(&self) -> u32 {
        self.travels
    }

    /// Sends a chat line (on offline servers `/dimension <id>` travels).
    pub fn send_chat(&self, text: &str) {
        let mut end = text.len().min(protocol::MAX_CHAT_LEN);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.link.remote.send_event(protocol::ClientEvent::Chat {
            text: text[..end].to_owned(),
        });
    }

    /// The player's body after the last tick.
    #[must_use]
    pub fn player(&self) -> &PlayerBody {
        &self.body
    }

    /// Whether the player has a position in a loaded world and moves.
    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.spawned && self.ready_around(self.body.pos)
    }

    /// Whether the player is at the edge of the loaded world: some column
    /// around where it will be in half a second is not here yet. Movement
    /// there is held (unloaded cells are solid, on the server too), so the
    /// game says why (T2-10).
    #[must_use]
    pub fn terrain_loading(&self) -> bool {
        if !self.is_playing() {
            return false;
        }
        let ahead = self.body.pos + self.body.vel * 10.0;
        let c = ColumnPos {
            x: (ahead.x / 16.0).floor() as i32,
            z: (ahead.z / 16.0).floor() as i32,
        };
        (-1..=1).any(|dx| {
            (-1..=1).any(|dz| {
                self.map
                    .column(ColumnPos {
                        x: c.x + dx,
                        z: c.z + dz,
                    })
                    .is_none()
            })
        })
    }

    /// Whether this session plays on a server.
    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.embedded.is_none()
    }

    fn ready_around(&self, p: DVec3) -> bool {
        let c = ColumnPos {
            x: (p.x / 16.0).floor() as i32,
            z: (p.z / 16.0).floor() as i32,
        };
        (-1..=1).all(|dx| {
            (-1..=1).all(|dz| {
                let n = ColumnPos {
                    x: c.x + dx,
                    z: c.z + dz,
                };
                if self.config.headless {
                    self.map.column(n).is_some()
                } else {
                    self.loader.is_ready(&self.map, n)
                }
            })
        })
    }

    /// Edits one cell on behalf of the player (bots; no pick or reach check
    /// on this side — the server checks).
    pub fn edit_cell(&mut self, pos: BlockPos, state: Option<BlockStateId>) -> bool {
        self.edit_for_test(pos, state)
    }

    /// Relights a capped number of edited sections. A failed pass keeps its
    /// edits for a later frame and is logged, once per kind of error until
    /// the queue empties.
    fn relight_edits(&mut self) {
        let result = self.editor.process_light(
            &self.map,
            &mut self.light,
            self.config.light_sections_per_frame,
        );
        match result {
            Err(e) if self.light_error.as_ref() != Some(&e) => {
                eprintln!("warning: relight failed, will retry: {e}");
                self.light_error = Some(e);
            }
            Ok(_) if self.editor.pending_light() == 0 => self.light_error = None,
            _ => {}
        }
    }

    /// One frame: stream the world around the player, place a new player on
    /// the ground once the spawn column exists, relight a capped number of
    /// sections, keep edited columns that leave the map, autosave.
    pub fn update(&mut self) -> Result<(), SessionError> {
        let t0 = Instant::now();
        let mut cost = UpdateCost::default();
        let viewer = Viewer {
            pos: self.body.pos.to_array(),
            velocity: (self.body.vel * 20.0).to_array(),
        };
        {
            let link = &mut self.link;
            let now = Instant::now();
            let dt = now.duration_since(link.last_frame);
            link.last_frame = now;
            link.offset *= (-dt.as_secs_f64() / SMOOTHING.as_secs_f64()).exp();
            let mut corrections: Vec<Correction> = Vec::new();
            for e in link.remote.poll() {
                match e {
                    RemoteEvent::Datagram(d) => {
                        if d.dimension != self.dimension {
                            continue;
                        }
                        if let Some(t) = d.ack_tick {
                            link.acked_tick = Some(link.acked_tick.map_or(t, |a| a.max(t)));
                        }
                        link.others.apply(&d, now);
                        let o = d.origin;
                        link.grids.apply(
                            &d.grids,
                            DVec3::new(f64::from(o.x), f64::from(o.y), f64::from(o.z)),
                            now,
                        );
                        if let Some(c) = d.correction {
                            corrections.push(c);
                        }
                    }
                    RemoteEvent::Column(dim, mut c) => {
                        if dim != self.dimension || c.bounds() != self.map.bounds() {
                            continue;
                        }
                        link.stats.columns += 1;
                        // Changes that arrived before their column.
                        for (pos, id) in link.late.remove(&c.pos()).unwrap_or_default() {
                            c.set(
                                pos.x.rem_euclid(16) as usize,
                                pos.y,
                                pos.z.rem_euclid(16) as usize,
                                id,
                                &self.registry,
                            );
                        }
                        link.forgotten.remove(&c.pos());
                        link.incoming.insert(c.pos(), c);
                    }
                    RemoteEvent::Packed(pos, payload) => {
                        if payload.dimension != self.dimension {
                            continue;
                        }
                        link.stats.columns += 1;
                        link.forgotten.remove(&pos);
                        link.packed.insert(pos, payload);
                    }
                    RemoteEvent::Blocks(dim, changes) => {
                        if dim != self.dimension {
                            continue;
                        }
                        for (pos, id) in changes {
                            if let Some(truth) = link.shadow.get_mut(&pos) {
                                // Our own edit is pending here: remember the
                                // server's state for when it resolves.
                                truth.0 = id;
                                continue;
                            }
                            let c = ColumnPos::of_block(pos);
                            if self.map.column(c).is_some() {
                                if self.map.get_block(pos) != Some(id) {
                                    let _ = self.editor.set_block(
                                        &mut self.map,
                                        &mut self.loader,
                                        pos,
                                        id,
                                    );
                                }
                            } else if let Some(col) = link.incoming.get_mut(&c) {
                                col.set(
                                    pos.x.rem_euclid(16) as usize,
                                    pos.y,
                                    pos.z.rem_euclid(16) as usize,
                                    id,
                                    &self.registry,
                                );
                            } else {
                                let list = link.late.entry(c).or_default();
                                if list.len() < LATE_CHANGES_PER_COLUMN {
                                    list.push((pos, id));
                                }
                            }
                        }
                    }
                    RemoteEvent::Grid(dim, grid) => {
                        if dim == self.dimension {
                            link.grids.insert(*grid, now);
                        }
                    }
                    RemoteEvent::GridRemoved(dim, id) => {
                        if dim == self.dimension {
                            link.grids.remove(id);
                        }
                    }
                    RemoteEvent::EditAck { seq, accepted } => {
                        let Some(pos) = link.pending.remove(&seq) else {
                            continue;
                        };
                        if !accepted {
                            link.stats.rejected_edits += 1;
                        }
                        let resolved = match link.shadow.get_mut(&pos) {
                            Some(t) => {
                                t.1 = t.1.saturating_sub(1);
                                (t.1 == 0).then_some(t.0)
                            }
                            None => None,
                        };
                        if let Some(truth) = resolved {
                            link.shadow.remove(&pos);
                            // The server's state wins: this keeps an accepted
                            // edit and rolls back a refused one.
                            if self.map.get_block(pos).is_some_and(|b| b != truth) {
                                let _ = self.editor.set_block(
                                    &mut self.map,
                                    &mut self.loader,
                                    pos,
                                    truth,
                                );
                            }
                        }
                    }
                    RemoteEvent::Forget(dim, c) => {
                        if dim != self.dimension {
                            continue;
                        }
                        link.packed.remove(&c);
                        link.late.remove(&c);
                        link.incoming.remove(&c);
                        if self.map.column(c).is_some() {
                            link.forgotten.insert(c);
                        }
                    }
                    RemoteEvent::Lod(dim, tile) => {
                        if dim == self.dimension {
                            self.far.receive(tile);
                        }
                    }
                    RemoteEvent::LodChanged(dim, tiles) => {
                        if dim == self.dimension {
                            self.far.stale(&tiles);
                        }
                    }
                    RemoteEvent::LodSection(dim, section) => {
                        if dim == self.dimension {
                            self.voxel.receive(section);
                        }
                    }
                    RemoteEvent::LodSectionsChanged(dim, sections) => {
                        if dim == self.dimension {
                            self.voxel.stale(&sections);
                        }
                    }
                    RemoteEvent::Respawn(spawn) => {
                        if spawn.dimension == self.dimension {
                            continue;
                        }
                        self.far.clear();
                        self.voxel.clear();
                        self.voxel.set_bounds(spawn.bounds());
                        // A travel (T4-02): everything of the old dimension
                        // goes, the new one streams in from the server.
                        corrections.clear();
                        // (Field by field: `poll` still borrows the remote.)
                        link.incoming.clear();
                        link.forgotten.clear();
                        link.packed.clear();
                        link.late.clear();
                        link.pending.clear();
                        link.shadow.clear();
                        link.history.clear();
                        link.recent.clear();
                        link.last_correction = None;
                        link.offset = DVec3::ZERO;
                        link.others = Others::default();
                        link.grids.clear();
                        self.ride = None;
                        self.loader.clear(&mut self.map, &mut self.light);
                        let mut old = Vec::new();
                        self.loader.take_unloaded(&mut old);
                        self.gone.extend(old.iter().map(Column::pos));
                        self.unsaved.clear();
                        self.map = WorldMap::new(Arc::clone(&self.registry), spawn.bounds());
                        self.editor = if self.config.headless {
                            Editor::headless(&self.map)
                        } else {
                            Editor::new(&self.map)
                        };
                        self.dimension = spawn.dimension;
                        // (Field by field: `self` is borrowed by the link.)
                        let dim = self.dimension;
                        let fp = crate::far_cache::fingerprint(&self.registry);
                        self.far.set_cache(self.far_cache_root.as_ref().map(|r| {
                            crate::far_cache::FarCache::new(r.join(format!("dim{dim}")), fp)
                        }));
                        self.travels += 1;
                        let scale = self
                            .gravity_scales
                            .get(usize::from(spawn.dimension))
                            .copied()
                            .unwrap_or(1.0);
                        self.physics = self.base_physics.clone().with_gravity_scale(scale);
                        self.body = PlayerBody {
                            pos: DVec3::from_array(spawn.position),
                            flying: spawn.flying,
                            ..PlayerBody::default()
                        };
                        self.prev = self.body;
                        self.yaw = f64::from(spawn.yaw);
                        self.pitch = f64::from(spawn.pitch);
                        if spawn.fly_speed > 0.0 {
                            self.fly_speed = spawn.fly_speed;
                        }
                        self.spawned = true;
                    }
                    RemoteEvent::Inventory { ack, slots } => {
                        let mut inv = Inventory::new();
                        for (i, st) in slots.into_iter().enumerate() {
                            inv.put(i, st);
                        }
                        self.server_inventory = inv;
                        // Everything up to `ack` is in the server's copy.
                        if link.inv_pending.iter().any(|p| p.0 == ack) {
                            while let Some((seq, _)) = link.inv_pending.pop_front() {
                                if seq == ack {
                                    break;
                                }
                            }
                        }
                        let mut predicted = self.server_inventory.clone();
                        let registry = &self.registry;
                        for a in link.inv_pending.iter().filter_map(|p| p.1.as_ref()) {
                            predicted.apply(a, self.mode, |s| registry.is_item(s));
                        }
                        self.inventory = predicted;
                    }
                    RemoteEvent::GameMode(m) => {
                        self.mode = m;
                        if !m.may_fly() {
                            self.body.flying = false;
                        }
                    }
                    RemoteEvent::Ended(m) => link.ended = Some(m),
                }
            }
            if let Some(m) = &link.ended {
                return Err(SessionError::Disconnected(m.clone()));
            }
            for c in corrections {
                reconcile(
                    link,
                    &c,
                    Predictor {
                        body: &mut self.body,
                        prev: &mut self.prev,
                        ride: &mut self.ride,
                        fly_speed: &mut self.fly_speed,
                    },
                    &self.physics,
                    &self.registry,
                    &MapBlocks {
                        map: &self.map,
                        swim: &self.swim,
                    },
                );
            }
            cost.source = t0.elapsed();
            link.stats.offset = link.offset.length();
            link.stats.others = link.others.len();
            if let Some(focus) = &link.focus {
                // Headless: columns near the player go straight into the
                // map; no light, meshes or loader.
                let center = ColumnPos {
                    x: (self.body.pos.x / 16.0).floor() as i32,
                    z: (self.body.pos.z / 16.0).floor() as i32,
                };
                focus.set(center);
                let near = |c: ColumnPos| {
                    (c.x - center.x).abs() <= HEADLESS_RADIUS + 1
                        && (c.z - center.z).abs() <= HEADLESS_RADIUS + 1
                };
                for (_, col) in link.incoming.drain() {
                    if near(col.pos()) {
                        let _ = self.map.insert_column(col);
                    }
                }
                // Columns the player walked up to: decode them now.
                let wanted: Vec<ColumnPos> = link
                    .packed
                    .keys()
                    .copied()
                    .filter(|&c| near(c) && self.map.column(c).is_none())
                    .collect();
                for c in wanted {
                    if let Some(p) = link.packed.remove(&c)
                        && let Some(mut col) = link.remote.unpack(&p)
                    {
                        for (pos, id) in link.late.remove(&c).unwrap_or_default() {
                            col.set(
                                pos.x.rem_euclid(16) as usize,
                                pos.y,
                                pos.z.rem_euclid(16) as usize,
                                id,
                                &self.registry,
                            );
                        }
                        let _ = self.map.insert_column(col);
                    }
                }
                // Decoded columns stay until the server forgets them
                // (bounded by its view radius).
                let far: Vec<ColumnPos> = self
                    .map
                    .column_positions()
                    .filter(|&c| link.forgotten.contains(&c))
                    .collect();
                for c in far {
                    self.map.remove_column(c);
                    link.forgotten.remove(&c);
                }
            } else if let Some(pool) = &self.pool {
                let incoming = &mut link.incoming;
                let calls = &mut cost.source_calls;
                let mut source = |c: ColumnPos| {
                    let col = incoming.remove(&c);
                    *calls += u32::from(col.is_some());
                    col
                };
                self.loader.tick_with_source(
                    &viewer,
                    &mut self.map,
                    &mut self.light,
                    pool,
                    Some(&mut source),
                );
                cost.loader_detail = self.loader.last_cost();
            }
        }
        let t1 = Instant::now();
        cost.loader = t1 - t0;
        if !self.spawned
            && let Some(h) = self
                .map
                .height(self.body.pos.x as i32, self.body.pos.z as i32)
        {
            self.body.pos.y = f64::from(h);
            self.prev = self.body;
            self.spawned = true;
        }
        self.relight_edits();
        let t2 = Instant::now();
        cost.light = t2 - t1;
        let gone = self.gone.len();
        let result = self.track_saves();
        cost.unloaded = (self.gone.len() - gone) as u32;
        let t3 = Instant::now();
        cost.saves = t3 - t2;
        let result = result.and_then(|()| {
            if self.last_save.elapsed() >= self.config.autosave && self.embedded.is_some() {
                self.save()?;
                cost.autosave = t3.elapsed();
            }
            Ok(())
        });
        let t_far = Instant::now();
        if self.far.distance() > 0.0 && self.spawned {
            let (remote, dim) = (&self.link.remote, self.dimension);
            let cone = (self.zoom_levels > 0).then(|| {
                let (sy, cy) = self.yaw.sin_cos();
                lod::ViewCone {
                    dir: [-sy, -cy],
                    half_angle: self.zoom_half_angle,
                    levels: self.zoom_levels,
                }
            });
            self.far.update(
                [self.body.pos.x, self.body.pos.z],
                cone,
                self.pool.as_ref(),
                |tiles| {
                    remote.send_event(protocol::ClientEvent::LodRequest {
                        dimension: dim,
                        tiles: tiles
                            .iter()
                            .map(|t| protocol::LodTileXz {
                                level: t.level,
                                x: t.x,
                                z: t.z,
                            })
                            .collect(),
                    });
                },
            );
            // The squares of voxel sections (T1-59), on the same rings.
            self.voxel.update(
                [self.body.pos.x, self.body.pos.z],
                self.pool.as_ref(),
                |sections| {
                    remote.send_event(protocol::ClientEvent::LodSectionRequest {
                        dimension: dim,
                        sections: sections
                            .iter()
                            .map(|k| protocol::LodSectionKey {
                                level: k.level,
                                x: k.x,
                                y: k.y,
                                z: k.z,
                            })
                            .collect(),
                    });
                },
            );
        }
        cost.far = t_far.elapsed();
        cost.total = t0.elapsed();
        self.cost = cost;
        result
    }

    /// Main-thread loading time per tick, in milliseconds (T1-48; see
    /// [`crate::loading::Loader::set_tick_budget`]).
    pub fn set_load_budget_ms(&mut self, ms: f32) {
        self.loader
            .set_tick_budget(Duration::from_secs_f32(ms.clamp(0.5, 8.0) / 1000.0));
    }

    /// GPU upload bytes per [`Self::render_updates`] call (T1-50): light
    /// and mesh batches nearest the player go first, the rest wait for the
    /// next frame. `None` uploads everything at once.
    pub fn set_upload_budget(&mut self, bytes: Option<usize>) {
        self.upload_budget = bytes;
    }

    /// Mesh batches and light sections waiting for upload (T1-50).
    #[must_use]
    pub fn pending_uploads(&self) -> (usize, usize) {
        (self.sync.pending(), self.light_pending.len())
    }

    /// Keeps far-LOD tiles of this world in `root` (T1-60): a dimension per
    /// folder, pruned to the configured limit on a background thread. Needs
    /// `SessionConfig::far_cache` and a job pool; otherwise does nothing.
    /// Single-player worlds use their folder; the app calls this for
    /// servers with [`server_far_cache`].
    pub fn use_far_cache(&mut self, root: PathBuf) {
        let Some((_, limit)) = self.config.far_cache.clone() else {
            return;
        };
        if self.pool.is_none() {
            return;
        }
        let prune_root = root.clone();
        let _ = std::thread::Builder::new()
            .name("far cache prune".into())
            .spawn(move || crate::far_cache::prune(&prune_root, limit));
        self.far_cache_root = Some(root);
        self.far.set_cache(self.far_cache_for(self.dimension));
    }

    fn far_cache_for(&self, dimension: u8) -> Option<crate::far_cache::FarCache> {
        self.far_cache_root.as_ref().map(|r| {
            crate::far_cache::FarCache::new(
                r.join(format!("dim{dimension}")),
                crate::far_cache::fingerprint(&self.registry),
            )
        })
    }

    /// Far-LOD tiles shown from the disk cache so far.
    #[must_use]
    pub fn far_cache_hits(&self) -> u64 {
        self.far.cache_hits
    }

    /// Far-LOD tiles looked up in the disk cache so far, shown from it or
    /// not (the server's copy may have been faster).
    #[must_use]
    pub fn far_cache_lookups(&self) -> u64 {
        self.far.cache_lookups
    }

    /// The far view distance in chunks (T1-28; 0 turns it off). Headless
    /// sessions never show it. Without the voxel far view (T1-59) its
    /// squares are not asked for: the tiles are shown everywhere.
    pub fn set_far_view(&mut self, chunks: u32) {
        if !self.config.headless {
            self.far.set_distance(chunks);
            let squares = if self.config.voxel_lod { chunks } else { 0 };
            self.voxel.set_distance(squares);
        }
    }

    /// The voxel far view (T1-59) on or off, at once. The embedded server
    /// learns it when the world is opened again: without it the rings are
    /// not generated ahead, and a square without sections keeps its tiles.
    pub fn set_voxel_lod(&mut self, on: bool) {
        if !self.config.headless && self.config.voxel_lod != on {
            self.config.voxel_lod = on;
            let chunks = (self.far_view() / 16.0) as u32;
            self.voxel.set_distance(if on { chunks } else { 0 });
        }
    }

    /// A zoomed view (T1-33): far tiles within `half_angle` (radians, on
    /// the ground) of where the player looks become `levels` levels finer;
    /// 0 levels is no zoom.
    pub fn set_lod_zoom(&mut self, levels: u8, half_angle: f64) {
        self.zoom_levels = levels;
        self.zoom_half_angle = half_angle;
    }

    /// The far view distance in blocks (0: off).
    #[must_use]
    pub fn far_view(&self) -> f64 {
        self.far.distance()
    }

    /// Holds and draws height tiles by screen-space error instead of the
    /// rings (T1-61); `None` returns to the rings.
    pub fn set_far_selection(&mut self, detail: Option<lod::traversal::Detail>) {
        self.far.set_selection(detail);
    }

    /// The height tiles to draw when they are selected by screen-space error
    /// (`None`: draw every resident one).
    #[must_use]
    pub fn far_selection(&self) -> Option<&[lod::TileKey]> {
        self.far.selection()
    }

    /// Block colors (RGBA8 by state id) for far-LOD meshes.
    pub fn set_lod_colors(&mut self, colors: Vec<crate::textures::LodColors>) {
        self.far.set_colors(colors.clone());
        self.voxel.set_colors(colors);
    }

    /// Far-LOD meshes and removals since the last call (the renderer's):
    /// height tiles and squares of voxel sections.
    pub fn lod_updates(&mut self, mut f: impl FnMut(crate::far::LodChange<'_>)) {
        self.far.take_changes(&mut f);
        self.voxel.take_changes(&mut f);
    }

    /// Far-LOD tiles shown, needed and in flight.
    #[must_use]
    pub fn lod_counts(&self) -> (usize, usize, usize) {
        self.far.counts()
    }

    /// Squares drawn from voxel LOD sections, wanted, and section keys
    /// asked for (T1-59).
    #[must_use]
    pub fn voxel_counts(&self) -> (usize, usize, usize) {
        self.voxel.counts()
    }

    /// Squares of voxel sections meshed so far (T1-59; debug screen).
    #[must_use]
    pub fn voxel_meshed(&self) -> u64 {
        self.voxel.meshed
    }

    /// The far pass must write its mask of squares again (T1-59): then
    /// `Some`, with the square the player is in (the mask's center; `None`
    /// before the first update, the tiles are shown everywhere).
    pub fn voxel_mask(&mut self) -> Option<Option<(i32, i32)>> {
        self.voxel.take_mask()
    }

    /// The squares drawn from voxel sections (T1-59): the far pass hides
    /// the height tiles under them.
    pub fn voxel_owned(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.voxel.owned()
    }

    /// Where the last [`Session::update`] spent its time.
    #[must_use]
    pub fn last_update_cost(&self) -> &UpdateCost {
        &self.cost
    }

    /// Notes edited columns and writes the ones that were unloaded.
    fn track_saves(&mut self) -> Result<(), SessionError> {
        self.dirty.clear();
        self.map.take_dirty(DirtyKind::Save, &mut self.dirty);
        for s in &self.dirty {
            self.unsaved.insert(ColumnPos::of_section(*s));
        }
        self.unloaded.clear();
        self.loader.take_unloaded(&mut self.unloaded);
        {
            let link = &mut self.link;
            // A column the server still keeps for us is kept for when the
            // player comes back; the server never resends it otherwise.
            for col in self.unloaded.drain(..) {
                self.gone.push(col.pos());
                if !link.forgotten.remove(&col.pos()) {
                    link.incoming.insert(col.pos(), col);
                }
            }
            self.unsaved.clear();
        }
        Ok(())
    }

    /// One 20 TPS step of the player. The player stays put until the
    /// columns around it are ready (no falling through unloaded ground).
    pub fn fixed_tick(&mut self, input: &PlayerInput) {
        self.prev = self.body;
        self.tick_cost = TickCost::default();
        if !self.is_playing() {
            return;
        }
        let t0 = Instant::now();
        let world = MapBlocks {
            map: &self.map,
            swim: &self.swim,
        };
        {
            let link = &mut self.link;
            // Simulate exactly what the server will: the intent as it goes
            // on the wire (quantized yaw, wheel steps applied at the tick).
            let mut i = intent(link.tick, input, self.yaw, self.pitch, link.fly_steps);
            if !self.mode.may_fly() {
                // Survival (T1-58): no flight; the server masks the same bit.
                i.buttons.0 &= !protocol::Buttons::FLY_TOGGLE;
            }
            link.fly_steps = 0;
            self.fly_speed = apply_fly_steps(
                self.fly_speed,
                i.fly_speed_steps,
                self.physics.fly_speed_range,
            );
            // Aboard a grid: the yaw goes out relative to it and the step
            // runs against its blocks.
            let aboard = self.ride.and_then(|r| {
                let grid = link.grids.get(r.grid)?;
                Some((r, grid))
            });
            let frame = if let Some((mut r, grid)) = aboard {
                let pose = grid.pose(t0);
                let yaw = self.yaw - ride::grid_yaw(&pose);
                i = Intent {
                    buttons: i.buttons,
                    fly_speed_steps: i.fly_speed_steps,
                    ..intent(i.tick, input, yaw, self.pitch, 0)
                };
                r.prev = r.body;
                step(
                    &mut r.body,
                    &physics_input(&i, self.fly_speed),
                    &self.physics,
                    &ride::GridBlocks {
                        grid: &grid.grid,
                        registry: &self.registry,
                    },
                );
                self.body = PlayerBody {
                    pos: ride::to_world(&pose, r.body.pos),
                    ..r.body
                };
                self.ride = Some(r);
                r.grid
            } else {
                self.ride = None;
                step(
                    &mut self.body,
                    &physics_input(&i, self.fly_speed),
                    &self.physics,
                    &world,
                );
                0
            };
            let mine = self.ride.map_or(self.body, |r| r.body);
            let t1 = Instant::now();
            self.tick_cost.physics = t1 - t0;
            i.state_hash = frame_hash(&mine, self.fly_speed, frame);
            link.history.push_back(Predicted {
                intent: i,
                after: mine,
                fly_after: self.fly_speed,
                frame,
            });
            while link.history.len() > PREDICTION_HISTORY {
                link.history.pop_front();
            }
            link.recent.push_back(i);
            while link.recent.len() > INTENT_COPIES {
                link.recent.pop_front();
            }
            link.remote.send_input(InputDatagram {
                ack_snapshot: link.others.latest(),
                intents: link.recent.iter().copied().collect(),
            });
            link.tick = link.tick.wrapping_add(1);
            self.tick_cost.send = t1.elapsed();
        }
    }

    /// Where the last [`Self::fixed_tick`] spent its time.
    #[must_use]
    pub fn last_tick_cost(&self) -> TickCost {
        self.tick_cost
    }

    /// Whether the player is flying.
    #[must_use]
    pub fn is_flying(&self) -> bool {
        self.body.flying
    }

    /// The fly speed multiplier, including wheel notches not yet sent (the
    /// server applies them with the next tick's intent, the same way).
    #[must_use]
    pub fn fly_speed(&self) -> f64 {
        apply_fly_steps(
            self.fly_speed,
            self.link.fly_steps.clamp(-128, 127) as i8,
            self.physics.fly_speed_range,
        )
    }

    /// Sets the fly speed multiplier as close as whole wheel notches
    /// (×1.25 each) get, within the movement profile's range.
    pub fn set_fly_speed(&mut self, speed: f64) {
        let [lo, hi] = self.physics.fly_speed_range;
        let target = speed.clamp(lo, hi);
        let steps = (target / self.fly_speed()).ln() / 1.25f64.ln();
        self.adjust_fly_speed(steps.round() as i32);
    }

    /// Changes the fly speed by mouse-wheel notches (×1.25 per notch), within
    /// the movement profile's range. Applied at the next tick, on both sides.
    pub fn adjust_fly_speed(&mut self, notches: i32) {
        self.link.fly_steps = (self.link.fly_steps + notches).clamp(-128, 127);
    }

    /// Turns the view (radians); pitch is clamped to straight up/down.
    pub fn look(&mut self, dyaw: f64, dpitch: f64) {
        self.yaw = (self.yaw + dyaw).rem_euclid(std::f64::consts::TAU);
        self.pitch = (self.pitch + dpitch).clamp(-1.55, 1.55);
    }

    /// Other players on a server, as drawn now (empty in single-player).
    #[must_use]
    pub fn others(&self) -> Vec<OtherEntity> {
        self.link
            .others
            .at(&self.link.grids, Instant::now())
            .collect()
    }

    /// The moving grids the server replicates.
    #[must_use]
    pub fn grids(&self) -> &ClientGrids {
        &self.link.grids
    }

    /// The grids changed since the last call ([`ClientGrids::take_changed`]).
    pub fn take_changed_grids(&mut self) -> Vec<u64> {
        self.link.grids.take_changed()
    }

    /// Reconciliation counters on a server.
    #[must_use]
    pub fn net_stats(&self) -> Option<NetStats> {
        let link = &self.link;
        Some(NetStats {
            bytes: link.remote.bytes(),
            datagrams: link.remote.datagrams(),
            pending_edits: link.pending.len(),
            ..link.stats
        })
    }

    /// Moves the predicted player without telling the server, to test
    /// reconciliation (a forced divergence).
    #[doc(hidden)]
    pub fn nudge_for_test(&mut self, by: DVec3) {
        self.body.pos += by;
    }

    /// Eye position interpolated `alpha` of the way into the current tick,
    /// and the view direction. On a server, corrections are smoothed out.
    #[must_use]
    pub fn camera(&self, alpha: f64) -> (DVec3, DVec3) {
        let offset = self.link.offset;
        // Aboard a grid the eye moves with the deck as it is drawn now.
        let aboard = self
            .ride
            .and_then(|r| Some((r, self.link.grids.get(r.grid)?)));
        let feet = match aboard {
            Some((r, g)) => ride::to_world(
                &g.pose(Instant::now()),
                interpolate(&r.prev, &r.body, alpha),
            ),
            None => interpolate(&self.prev, &self.body, alpha),
        } + offset;
        let eye = feet + DVec3::new(0.0, self.physics.eye_height, 0.0);
        (eye, self.view_dir())
    }

    /// Unit view direction (yaw 0 looks towards −Z).
    #[must_use]
    pub fn view_dir(&self) -> DVec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        DVec3::new(-sy * cp, sp, -cy * cp)
    }

    /// Block and sky light (0–15) at `pos`, if its section is lit (T1-49,
    /// the debug screen).
    #[must_use]
    pub fn light_at(&self, pos: BlockPos) -> Option<(u8, u8)> {
        let l = self.light.get(SectionPos {
            x: pos.x.div_euclid(16),
            y: pos.y.div_euclid(16),
            z: pos.z.div_euclid(16),
        })?;
        let (x, y, z) = (
            pos.x.rem_euclid(16) as usize,
            pos.y.rem_euclid(16) as usize,
            pos.z.rem_euclid(16) as usize,
        );
        let i = (y * 16 + z) * 16 + x;
        Some((l.block.get(i), l.sky.get(i)))
    }

    /// The moving grid the player rides, if any (T4-05).
    #[must_use]
    pub fn riding(&self) -> Option<u64> {
        self.ride.map(|r| r.grid)
    }

    /// View yaw and pitch in radians (yaw 0 looks towards −Z).
    #[must_use]
    pub fn yaw_pitch(&self) -> (f64, f64) {
        (self.yaw, self.pitch)
    }

    /// The block under the crosshair.
    #[must_use]
    pub fn target(&self) -> Option<RayHit> {
        if !self.is_playing() {
            return None;
        }
        pick(
            &self.map,
            self.body.eye(&self.physics),
            self.view_dir(),
            self.physics.reach,
            &self.swim,
        )
    }

    /// Breaks the targeted block.
    pub fn dig(&mut self) -> bool {
        let Some(hit) = self.target() else {
            return false;
        };
        let old = self.map.get_block(hit.block);
        let done = dig(&mut self.editor, &mut self.map, &mut self.loader, &hit).is_ok();
        if done && let Some(old) = old {
            // Survival (T1-58): the block's drop, predicted.
            let gain = (!self.mode.is_creative())
                .then(|| self.registry.drop_of(old))
                .flatten()
                .map(|item| Action::Gain { item });
            if let Some(seq) = self.predicted(hit.block, old, None, 0) {
                self.pend(seq, gain);
            }
        }
        done
    }

    /// Hold to dig (T1-38): advances digging by `dt` seconds with the dig
    /// button `held`, and breaks the target once its break time has passed
    /// (`crate::digging`). Returns whether a block broke this call.
    pub fn dig_tick(&mut self, dt: f32, held: bool) -> bool {
        let creative = self.mode.is_creative();
        let target = if held {
            self.target().and_then(|hit| {
                let state = self.map.get_block(hit.block)?;
                // Creative digs at once (T1-58).
                let hardness = if creative {
                    None
                } else {
                    self.registry.hardness(state)
                };
                Some((hit.block, hardness))
            })
        } else {
            None
        };
        match self.digging.tick(dt, held, target) {
            crate::digging::DigStep::Break => self.dig(),
            _ => false,
        }
    }

    /// The block being dug and its crack stage 0..=9, for the renderer.
    #[must_use]
    pub fn crack(&self) -> Option<(BlockPos, u8)> {
        self.digging.crack_stage()
    }

    /// Sends a predicted edit to the server; `state` is `None` for digging,
    /// `slot` the hotbar slot a placed block comes from. Returns the edit's
    /// `seq`, or `None` when it was undone at once (a block the server does
    /// not know).
    fn predicted(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        state: Option<BlockStateId>,
        slot: u8,
    ) -> Option<u32> {
        let link = &mut self.link;
        let event = match state {
            None => Some(protocol::ClientEvent::Dig {
                seq: link.next_seq,
                dimension: self.dimension,
                pos: pos.into(),
            }),
            Some(id) => link
                .remote
                .server_state(id)
                .map(|state| protocol::ClientEvent::Place {
                    seq: link.next_seq,
                    dimension: self.dimension,
                    pos: pos.into(),
                    state,
                    slot,
                }),
        };
        let Some(event) = event else {
            // The server does not know this block: undo at once.
            let _ = self
                .editor
                .set_block(&mut self.map, &mut self.loader, pos, old);
            return None;
        };
        let seq = link.next_seq;
        link.pending.insert(seq, pos);
        link.shadow.entry(pos).or_insert((old, 0)).1 += 1;
        link.next_seq = link.next_seq.wrapping_add(1).max(1);
        link.remote.send_event(event);
        Some(seq)
    }

    /// Records our change `seq` and applies its inventory effect to the
    /// predicted inventory (T1-58).
    fn pend(&mut self, seq: u32, action: Option<Action>) {
        if let Some(a) = &action {
            let registry = &self.registry;
            self.inventory.apply(a, self.mode, |s| registry.is_item(s));
        }
        self.link.inv_pending.push_back((seq, action));
        // A server that never answers cannot grow this without bound.
        while self.link.inv_pending.len() > 4096 {
            self.link.inv_pending.pop_front();
        }
    }

    /// The game mode (T1-58).
    #[must_use]
    pub fn game_mode(&self) -> GameMode {
        self.mode
    }

    /// Asks the server for game mode `mode` (it answers with the mode it
    /// applies; a server that forbids switching keeps the old one).
    pub fn set_game_mode(&self, mode: GameMode) {
        self.link
            .remote
            .send_event(protocol::ClientEvent::SetGameMode {
                mode: mode.to_wire(),
            });
    }

    /// The predicted inventory (T1-58).
    #[must_use]
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    /// Changes the inventory (the inventory screen, T1-58): applied at once
    /// if valid and sent to the server, which has the last word. Returns
    /// whether it was valid here.
    pub fn inventory_action(&mut self, action: Action) -> bool {
        let registry = &self.registry;
        let mut probe = self.inventory.clone();
        if !probe.apply(&action, self.mode, |s| registry.is_item(s)) {
            return false;
        }
        let wire = match action {
            Action::Move { from, to, count } => protocol::InventoryAction::Move { from, to, count },
            Action::Set { slot, stack } => {
                let stack = match stack {
                    Some(st) => match self.link.remote.server_state(st.item) {
                        Some(state) => protocol::WireStack {
                            state,
                            count: st.count,
                        },
                        None => return false,
                    },
                    None => protocol::WireStack::default(),
                };
                protocol::InventoryAction::Set { slot, stack }
            }
            Action::Use { .. } | Action::Gain { .. } => return false,
        };
        let seq = self.link.next_seq;
        self.link.next_seq = seq.wrapping_add(1).max(1);
        self.link
            .remote
            .send_event(protocol::ClientEvent::Inventory { seq, action: wire });
        self.pend(seq, Some(action));
        true
    }

    /// Picks the targeted block into hotbar slot `selected` (the middle
    /// button, T1-58): selects a hotbar slot that holds its item; else in
    /// creative fills `selected` with a stack of it, in survival swaps a
    /// stack of it from the main inventory into `selected`. Returns the slot
    /// to select.
    pub fn pick_block(&mut self, selected: usize) -> usize {
        let Some(item) = self
            .target()
            .and_then(|hit| self.map.get_block(hit.block))
            .and_then(|s| self.registry.item_of(s))
        else {
            return selected;
        };
        let has = |i: usize| self.inventory.get(i).is_some_and(|s| s.item == item);
        if let Some(i) = (0..sim::inventory::HOTBAR_SLOTS).find(|&i| has(i)) {
            return i;
        }
        let Ok(to) = u8::try_from(selected) else {
            return selected;
        };
        if self.mode.is_creative() {
            self.inventory_action(Action::Set {
                slot: to,
                stack: Some(ItemStack {
                    item,
                    count: sim::inventory::MAX_STACK,
                }),
            });
        } else if let Some(from) =
            (sim::inventory::HOTBAR_SLOTS..sim::inventory::SLOTS).find(|&i| has(i))
            && let (Ok(from), Some(st)) = (u8::try_from(from), self.inventory.get(from))
        {
            self.inventory_action(Action::Move {
                from,
                to,
                count: st.count,
            });
        }
        selected
    }

    /// Edits one cell as if the player had picked it (no reach or pick
    /// check on this side: tests use it to make the server refuse an edit).
    #[doc(hidden)]
    pub fn edit_for_test(&mut self, pos: BlockPos, state: Option<BlockStateId>) -> bool {
        let Some(old) = self.map.get_block(pos) else {
            return false;
        };
        let id = state.unwrap_or(BlockStateId::AIR);
        if self
            .editor
            .set_block(&mut self.map, &mut self.loader, pos, id)
            .is_err()
        {
            return false;
        }
        if let Some(seq) = self.predicted(pos, old, state, 0) {
            self.pend(seq, None);
        }
        true
    }

    /// Light of the world (tests compare it with a fresh lighting).
    #[doc(hidden)]
    #[must_use]
    pub fn light_for_test(&self) -> &WorldLight {
        &self.light
    }

    /// Edits whose relighting is still queued.
    #[must_use]
    pub fn pending_light(&self) -> usize {
        self.editor.pending_light()
    }

    /// Places the item of hotbar slot `slot` against the targeted face
    /// (T1-58): survival uses one of its items; an empty slot places
    /// nothing.
    pub fn place_from(&mut self, slot: usize) -> bool {
        let (Some(st), Ok(s)) = (self.inventory.get(slot), u8::try_from(slot)) else {
            return false;
        };
        self.place_in(st.item, s)
    }

    /// Places `id` against the targeted face, as if from hotbar slot 0
    /// (bots and tools; in survival the server refuses it unless slot 0
    /// holds `id`).
    pub fn place(&mut self, id: BlockStateId) -> bool {
        self.place_in(id, 0)
    }

    fn place_in(&mut self, id: BlockStateId, slot: u8) -> bool {
        let Some(hit) = self.target() else {
            return false;
        };
        let at = hit.place_pos();
        let old = self.map.get_block(at);
        let placer = Placer {
            body: &self.body,
            cfg: &self.physics,
            swim: &self.swim,
        };
        let done = matches!(
            place(
                &mut self.editor,
                &mut self.map,
                &mut self.loader,
                &hit,
                id,
                placer
            ),
            Ok(Some(_))
        );
        if done
            && let Some(old) = old
            && let Some(seq) = self.predicted(at, old, Some(id), slot)
        {
            self.pend(seq, Some(Action::Use { slot, item: id }));
        }
        done
    }

    /// Grass and leaves in their biome's colors, or one default color
    /// everywhere (T1-56). A change uploads every column's tints again.
    pub fn set_biome_colors(&mut self, on: bool) {
        if on != self.biome_colors {
            self.biome_colors = on;
            std::mem::swap(&mut self.tint_palette, &mut self.other_palette);
            self.tinted.clear();
        }
    }

    /// Biome tints for the renderer (T1-46): each column that arrived since
    /// the last call, and each earlier column that was blended without a
    /// neighbour that has now arrived, blended (`tints::blend_column`) and
    /// handed to `upload`. Columns loaded only scan the map when its column
    /// count differs from the tinted count (call after
    /// [`Self::render_updates`], which forgets unloaded columns).
    pub fn tint_updates(&mut self, mut upload: impl FnMut(ColumnPos, &crate::tints::ColumnTints)) {
        if self.map.len() == self.tinted.len() {
            return;
        }
        // Columns dropped without passing through `gone` (a new map).
        if self.tinted.len() > self.map.len() {
            let map = &self.map;
            self.tinted.retain(|c, _| map.column(*c).is_some());
        }
        self.tint_new.clear();
        self.tint_new.extend(
            self.map
                .column_positions()
                .filter(|c| !self.tinted.contains_key(c)),
        );
        self.tint_redo.clear();
        for c in &self.tint_new {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let n = ColumnPos {
                        x: c.x + dx,
                        z: c.z + dz,
                    };
                    if self.tinted.get(&n) == Some(&false) {
                        self.tint_redo.push(n);
                    }
                }
            }
        }
        self.tint_redo.sort_unstable_by_key(|c| (c.x, c.z));
        self.tint_redo.dedup();
        for c in self.tint_new.iter().chain(&self.tint_redo) {
            if let Some(t) = crate::tints::blend_column(&self.map, *c, &self.tint_palette) {
                upload(*c, &t);
                self.tinted.insert(*c, t.complete);
            }
        }
    }

    /// Hands the renderer what changed since the last call, in this order:
    /// sections of unloaded columns (their light must be dropped, else the
    /// GPU light atlas fills up and stale light shows through), re-packed
    /// render batches (an empty batch means "remove") and sections with new
    /// light.
    pub fn render_updates(
        &mut self,
        mut removed_section: impl FnMut(SectionPos),
        mut batch: impl FnMut(IVec3, &PackedBatch),
        mut section_light: impl FnMut(SectionPos, &SectionLight),
    ) {
        let b = self.map.bounds();
        for c in self.gone.drain(..) {
            // Its tints are blended again if it comes back.
            self.tinted.remove(&c);
            // A column loaded again in the meantime keeps its light.
            if self.map.column(c).is_some() {
                continue;
            }
            for i in 0..b.section_count as i32 {
                removed_section(SectionPos {
                    x: c.x,
                    y: b.min_section_y + i,
                    z: c.z,
                });
            }
        }
        // T1-50: within the upload budget, nearest first: light before
        // meshes (a mesh drawn before its light shows the wrong light).
        let mut budget = self.upload_budget.unwrap_or(usize::MAX);
        let p = self.body.pos;
        let near_section = IVec3::new(
            (p.x / 16.0).floor() as i32,
            (p.y / 16.0).floor() as i32,
            (p.z / 16.0).floor() as i32,
        );
        self.light_order.clear();
        self.light.take_changed(&mut self.light_order);
        self.light_pending.extend(self.light_order.drain(..));
        self.light_order.extend(self.light_pending.iter().copied());
        self.light_order.sort_unstable_by_key(|sp| {
            let d = IVec3::new(sp.x, sp.y, sp.z) - near_section;
            (d.length_squared(), sp.x, sp.y, sp.z)
        });
        let mut first = true;
        for &sp in &self.light_order {
            let Some(l) = self.light.get(sp) else {
                self.light_pending.remove(&sp); // its column unloaded
                continue;
            };
            let bytes = light_upload_bytes(l);
            if !first && bytes > budget {
                continue; // uniform sections (no bytes) still go
            }
            first = false;
            budget = budget.saturating_sub(bytes);
            section_light(sp, l);
            self.light_pending.remove(&sp);
        }
        self.sync.collect(&mut self.loader);
        let near_batch = near_section.div_euclid(IVec3::splat(4));
        self.sync.upload_within(&mut budget, near_batch, &mut batch);
    }

    /// Writes edited columns that are still loaded and `world.toml`.
    pub fn save(&mut self) -> Result<(), SessionError> {
        self.track_saves()?;
        let Some((_, dir)) = &self.embedded else {
            return Ok(()); // a dedicated server saves its world
        };
        // The embedded server saves blocks and the player (autosave, leave,
        // shutdown); `world.toml` keeps the menu's view of the world.
        if self.spawned {
            self.info.player.pos = Some(self.body.pos.to_array());
        }
        self.info.player.yaw = self.yaw;
        self.info.player.flying = self.body.flying;
        self.info.player.fly_speed = self.fly_speed();
        self.info.player.pitch = self.pitch;
        self.info.last_played = now();
        self.info.save(dir)?;
        self.last_save = Instant::now();
        Ok(())
    }

    /// Saves and closes: leaves the server; in single-player the embedded
    /// server then saves the world and stops.
    pub fn close(mut self) -> Result<(), SessionError> {
        // Let the server apply the intents and answer the edits already
        // sent (else the last steps or a block placed just before quitting
        // could be lost), at most a moment.
        let deadline = Instant::now() + Duration::from_secs(2);
        let last_sent = self.link.tick.checked_sub(1);
        while (!self.link.pending.is_empty()
            || last_sent.is_some_and(|t| self.link.acked_tick.is_none_or(|a| a < t)))
            && self.link.ended.is_none()
            && Instant::now() < deadline
        {
            if self.update().is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        self.save()?;
        let embedded = self.embedded.take();
        let Self { link, .. } = self;
        link.remote.leave();
        if let Some((server, _)) = embedded {
            server.shutdown();
        }
        Ok(())
    }
}

/// The predicted state a correction rewrites.
struct Predictor<'a> {
    body: &'a mut PlayerBody,
    prev: &'a mut PlayerBody,
    ride: &'a mut Option<Riding>,
    fly_speed: &'a mut f64,
}

/// Applies the server's correction for one tick and replays the later
/// intents on top, in the world or aboard the grid the server says.
fn reconcile(
    link: &mut Link,
    c: &Correction,
    state: Predictor<'_>,
    physics: &PhysicsConfig,
    registry: &Registry,
    world: &MapBlocks<'_>,
) {
    if link.last_correction.is_some_and(|t| c.tick <= t) {
        return; // a repeat of one already applied
    }
    let grid = if c.frame == 0 {
        None
    } else {
        match link.grids.get(c.frame) {
            Some(g) => Some(g),
            // The grid has not arrived yet: the server repeats itself.
            None => return,
        }
    };
    let (mut b, mut fly) = corrected(c);
    let at = link.history.iter().position(|p| p.intent.tick == c.tick);
    if let Some(i) = at {
        let p = &link.history[i];
        if frame_hash(&p.after, p.fly_after, p.frame) == frame_hash(&b, fly, c.frame) {
            return; // the prediction already agrees (a repeated correction)
        }
    }
    link.last_correction = Some(c.tick);
    let before = state.body.pos;
    let mut last_prev = b;
    if let Some(i) = at {
        link.history[i].after = b;
        link.history[i].fly_after = fly;
        link.history[i].frame = c.frame;
        for p in link.history.iter_mut().skip(i + 1) {
            last_prev = b;
            fly = apply_fly_steps(fly, p.intent.fly_speed_steps, physics.fly_speed_range);
            let input = physics_input(&p.intent, fly);
            match grid {
                Some(g) => step(
                    &mut b,
                    &input,
                    physics,
                    &ride::GridBlocks {
                        grid: &g.grid,
                        registry,
                    },
                ),
                None => step(&mut b, &input, physics, world),
            }
            p.after = b;
            p.fly_after = fly;
            p.frame = c.frame;
        }
    }
    let (body, prev) = match grid {
        Some(g) => {
            let pose = g.pose(Instant::now());
            let place = |b: PlayerBody| PlayerBody {
                pos: ride::to_world(&pose, b.pos),
                ..b
            };
            *state.ride = Some(Riding {
                grid: c.frame,
                prev: last_prev,
                body: b,
            });
            (place(b), place(last_prev))
        }
        None => {
            *state.ride = None;
            (b, last_prev)
        }
    };
    let jump = before - body.pos;
    link.stats.corrections += 1;
    link.stats.max_correction = link.stats.max_correction.max(jump.length());
    link.offset += jump;
    if link.offset.length() > SNAP_DISTANCE {
        link.offset = DVec3::ZERO;
    }
    *state.body = body;
    *state.prev = prev;
    *state.fly_speed = fly;
}

/// The `core` mod's data a session needs.
struct ModData {
    registry: Arc<Registry>,
    gen_config: WorldgenConfig,
    base_physics: PhysicsConfig,
    gravity_scales: Vec<f64>,
    swim: Vec<BlockStateId>,
}

impl ModData {
    fn load(mods: &ModSet) -> Result<Self, SessionError> {
        let data_err = |e: &dyn std::fmt::Display| SessionError::Data(e.to_string());
        let b = mods.registry_builder().map_err(|e| data_err(&e))?;
        let registry = Arc::new(b.build().map_err(|e| data_err(&e))?);
        let src = mods
            .read_slot(
                &world::modset::worldgen_slot("overworld"),
                "worldgen/overworld.toml",
            )
            .map_err(|e| data_err(&e))?;
        let gen_config = WorldgenConfig::from_toml(&src, &registry).map_err(|e| data_err(&e))?;
        let physics_src = mods
            .read_slot(world::modset::MOVEMENT_SLOT, "movement/profile.toml")
            .map_err(|e| data_err(&e))?;
        // The same dimension scaling as the server, so predictions agree;
        // the protocol numbers dimensions by their sorted ids, as here.
        let gravity_scales = world::dimension::from_mods(mods)
            .map_err(|e| data_err(&e))?
            .values()
            .map(|d| d.physics.player_gravity_scale)
            .collect();
        let base_physics = PhysicsConfig::from_toml(&physics_src).map_err(|e| data_err(&e))?;
        let swim = base_physics.swim_ids(&registry).map_err(|e| data_err(&e))?;
        Ok(Self {
            registry,
            gen_config,
            base_physics,
            gravity_scales,
            swim,
        })
    }
}

/// GPU bytes one section's light takes to upload (T1-50): a brick of
/// 16³ texels, or next to nothing when the section is uniform.
fn light_upload_bytes(l: &SectionLight) -> usize {
    match (&l.block, &l.sky) {
        (light::Nibbles::Single(_), light::Nibbles::Single(_)) => 0,
        _ => 4096,
    }
}

/// Where a server's far-LOD cache lives under the servers folder: one folder
/// per address (`:` is replaced, so the name is valid on every system).
#[must_use]
pub fn server_far_cache(servers: &Path, addr: std::net::SocketAddr) -> PathBuf {
    let name: String = addr
        .to_string()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    servers.join(name).join("lod_cache")
}
