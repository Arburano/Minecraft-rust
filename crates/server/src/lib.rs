//! Dedicated server: world, player join and column streaming (T2-02).
//!
//! Spec:
//! - `docs/architecture/networking-protocol.md` (handshake, channels)
//! - `docs/architecture/server-regions.md` (one region for now; T2-06)
//! - `docs/architecture/auth-and-assets.md` ("Offline mode"), `docs/legal.md` rule 7
//!
//! Threads: a small tokio runtime for QUIC (accept loop, one task per
//! connection, one task per column stream), the world thread (20 TPS, owns
//! the world map), the generation job pool and the storage thread.

pub mod capabilities;
// Shared with the client (T2-11); re-exported so `server::input` and
// `server::replication` keep working.
pub use netcode::{input, replication};
pub mod columns;
pub mod conn;
pub mod entities;
pub mod game;
#[cfg(feature = "moving_grids")]
pub mod grids;
pub mod instances;
pub mod lod;
pub mod metrics;
pub mod mods;
pub mod node;
pub mod partition;
pub mod players;
pub mod region;
pub mod region_mods;
pub mod storage;
pub mod voxel_lod;
pub mod zones;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use auth::AdmissionPolicy;
use quinn::rustls::pki_types::PrivateKeyDer;
use serde::{Deserialize, Serialize};
use sim::physics::PhysicsConfig;
use world::storage::WorldStore;
use world::{ModSet, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

use crate::conn::ConnContext;
use crate::game::{World, WorldSetup};
use crate::storage::Storage;

/// Default game port.
pub const DEFAULT_PORT: u16 = 47_777;
/// Default streamed column radius: render distance 12 plus the 2 columns the
/// client needs around it to light and mesh the border (`loading.rs`).
pub const DEFAULT_VIEW_DISTANCE: i32 = 14;
/// Default simulated column radius (`server-regions.md`: 6–8 chunks).
pub const DEFAULT_SIM_DISTANCE: i32 = 8;
/// [`ServerConfig::voxel_lod_ahead`]: the voxel LOD rings are generated as
/// far as the client's reach, 16 times the view distance and at most 12
/// chunks of it ([`voxel_lod::ahead_radius`]).
pub const VOXEL_LOD_AHEAD_AUTO: i32 = -1;

/// Everything the server needs to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// UDP address for QUIC.
    pub listen: SocketAddr,
    /// Who may join.
    pub policy: AdmissionPolicy,
    /// The world folder (created if missing).
    pub world_dir: PathBuf,
    /// The mods of the build the server runs (ADR-0017): blocks from every
    /// mod, generation, player physics and entity limits from the mods that
    /// provide them.
    pub mods: ModSet,
    /// Seed for a new world; an existing world keeps its own.
    pub seed: Option<u64>,
    /// Streamed column radius (≥ 10: render distance ≥ 8, PRD §14).
    pub view_distance: i32,
    /// Generation worker threads.
    pub threads: usize,
    /// Region tick threads (`server-regions.md`: ≈ 80% of the cores left
    /// after network, storage and generation).
    pub region_threads: usize,
    /// Simulated column radius around each player (6–8, `server-regions.md`);
    /// the rest of the view radius is only streamed.
    pub sim_distance: i32,
    /// Test entities spawned around the world spawn at start (T2-07).
    pub test_walkers: usize,
    /// Vertical extent of the world.
    pub bounds: WorldBounds,
    /// Announce the server on the LAN (only offline servers on a private
    /// non-loopback address ever do; legal.md rule 7).
    pub lan_announce: bool,
    /// Display name.
    pub server_name: String,
    /// Message of the day.
    pub motd: String,
    /// Factories of the optional subsystems (ADR-0018); only those of the
    /// build's capabilities start.
    pub subsystems: capabilities::SubsystemRegistry,
    /// Game mode of new players and whether players may switch (T1-58).
    pub game_modes: game::GameModeRules,
    /// Radius in columns generated ahead for the voxel LOD rings (T1-59,
    /// ADR-0023 decision 6): around the spawn and each player in the
    /// overworld, around each player in the other dimensions; 0 is off;
    /// [`VOXEL_LOD_AHEAD_AUTO`], the default, is as far as the client's
    /// rings reach.
    pub voxel_lod_ahead: i32,
    /// Bytes of voxel LOD section messages kept in memory; above it the
    /// least recently requested saved sections are dropped and read back
    /// from `lod_voxels/` when asked for (ADR-0023 decision 6).
    pub voxel_lod_memory: usize,
    /// Most live instances of all templates together (T4-09; each template
    /// also has its own limit).
    pub max_instances: usize,
    /// Where compiled mods are kept between starts (T3-03); `None` compiles
    /// at every start. The files are native code the server runs: a folder
    /// only the server writes, never inside a world or a mod
    /// ([`mods::default_cache_dir`]).
    pub mod_cache_dir: Option<PathBuf>,
}

impl ServerConfig {
    /// Defaults for a world in `world_dir`.
    #[must_use]
    pub fn new(
        listen: SocketAddr,
        policy: AdmissionPolicy,
        world_dir: PathBuf,
        mods: ModSet,
    ) -> Self {
        Self {
            listen,
            policy,
            world_dir,
            mods,
            seed: None,
            view_distance: DEFAULT_VIEW_DISTANCE,
            threads: std::thread::available_parallelism()
                .map_or(2, |n| n.get().saturating_sub(2).max(1)),
            region_threads: std::thread::available_parallelism()
                .map_or(2, |n| (n.get() * 4 / 5).max(1)),
            sim_distance: DEFAULT_SIM_DISTANCE,
            test_walkers: 0,
            bounds: WorldBounds::default(),
            lan_announce: true,
            server_name: "Voxel Engine server".into(), // OPEN-QUESTION: 15
            motd: String::new(),
            subsystems: capabilities::SubsystemRegistry::builtin(),
            game_modes: game::GameModeRules::default(),
            voxel_lod_ahead: VOXEL_LOD_AHEAD_AUTO,
            voxel_lod_memory: voxel_lod::VoxelLodStorage::DEFAULT_MEMORY_LIMIT,
            max_instances: 16,
            mod_cache_dir: None,
        }
    }
}

/// Errors while starting the server.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// Mod data could not be read.
    #[error("mod data: {0}")]
    Data(String),
    /// The world folder could not be used.
    #[error("world: {0}")]
    World(String),
    /// Networking could not start.
    #[error("network: {0}")]
    Net(String),
}

/// `<world>/server.toml`: what the server remembers about its world.
#[derive(Serialize, Deserialize)]
struct WorldMeta {
    seed: u64,
    /// The overworld generator that made the world: `<mod>:<engine>`, e.g.
    /// `overworld:classic` (absent in worlds made before engines existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generator: Option<String>,
    /// Gameplay slot → provider (`mod@version`) the world was last opened
    /// with (ADR-0013, T1-18).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    slots: std::collections::BTreeMap<String, String>,
    /// Engine capabilities whose data this world may hold (ADR-0018): every
    /// capability of every build that opened it. A build without one of them
    /// refuses the world.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    capabilities: Vec<String>,
}

/// The overworld generator of a build: the mod that fills the overworld's
/// generation slot and its engine.
fn generator_id(mods: &ModSet, engine: &worldgen::Engine) -> String {
    let provider = mods
        .slot(&world::modset::worldgen_slot("overworld"))
        .map_or("unknown", |m| m.id.as_str());
    format!("{provider}:{}", engine.name())
}

/// The slot choices of a build, as stored in `server.toml`: the provider
/// and the mods that add to its lists (T1-27), e.g.
/// `overworld_plus@0.1.0 + swamps@0.2.0`.
fn slot_choices(mods: &ModSet) -> std::collections::BTreeMap<String, String> {
    mods.mods()
        .iter()
        .flat_map(|m| {
            m.provides.iter().map(move |s| {
                let mut v = format!("{}@{}", m.id, m.version);
                for e in mods.extenders(s) {
                    v.push_str(&format!(" + {}@{}", e.id, e.version));
                }
                (s.clone(), v)
            })
        })
        .collect()
}

/// Reads or creates `server.toml`: the seed, the generator, which must
/// match the build's (new terrain from another generator would not fit the
/// saved terrain at the borders), and the slot choices. A changed movement
/// provider is allowed (nothing in the world depends on it) and reported in
/// `notices`.
fn world_seed(
    config: &ServerConfig,
    generator: &str,
    notices: &mut Vec<String>,
) -> Result<u64, ServerError> {
    let slots = slot_choices(&config.mods);
    let path = config.world_dir.join("server.toml");
    let write = |meta: &WorldMeta| {
        let text = toml::to_string(meta).map_err(|e| ServerError::World(e.to_string()))?;
        std::fs::write(&path, text).map_err(|e| ServerError::World(e.to_string()))
    };
    if let Ok(text) = std::fs::read_to_string(&path) {
        let mut meta: WorldMeta = toml::from_str(&text)
            .map_err(|e| ServerError::World(format!("{}: {e}", path.display())))?;
        match &meta.generator {
            Some(g) if g != generator => {
                return Err(ServerError::World(format!(
                    "this world was generated by {g}, but build {} generates with {generator}; \
                     open it with a build that has the same overworld module",
                    config.mods.build()
                )));
            }
            Some(_) => {}
            None => meta.generator = Some(generator.to_owned()),
        }
        let capabilities =
            capabilities::check_world(&meta.capabilities, &config.mods, &config.world_dir)
                .map_err(ServerError::World)?
                .names();
        for (slot, now) in &slots {
            if let Some(before) = meta.slots.get(slot)
                && before != now
            {
                notices.push(format!(
                    "slot {slot}: this world was last opened with {before}, now {now}"
                ));
            }
        }
        if meta.slots != slots
            || meta.generator.as_deref() != Some(generator)
            || meta.capabilities != capabilities
        {
            meta.slots = slots;
            meta.capabilities = capabilities;
            write(&meta)?;
        }
        return Ok(meta.seed);
    }
    let seed = config.seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64)
    });
    write(&WorldMeta {
        seed,
        generator: Some(generator.to_owned()),
        slots,
        capabilities: config.mods.capabilities().names(),
    })?;
    Ok(seed)
}

/// A private LAN address (RFC 1918, IPv6 unique local) — not loopback: the
/// address an offline server may announce on.
fn lan_private(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private(),
        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// Broadcasts the LAN announcement every few seconds until `stop`.
fn start_announcer(port: u16, name: String, stop: Arc<AtomicBool>) {
    let packet = protocol::lan::LanAnnouncement {
        protocol: protocol::PROTOCOL_VERSION,
        port,
        name,
    }
    .encode();
    let _ = std::thread::Builder::new()
        .name("lan-announce".into())
        .spawn(move || {
            let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else {
                return;
            };
            if socket.set_broadcast(true).is_err() {
                return;
            }
            let target =
                std::net::SocketAddr::from(([255, 255, 255, 255], protocol::lan::LAN_PORT));
            while !stop.load(Ordering::Relaxed) {
                let _ = socket.send_to(&packet, target);
                std::thread::sleep(Duration::from_secs(protocol::lan::LAN_INTERVAL_SECS));
            }
        });
}

/// A running server. Dropping it without [`Server::shutdown`] stops it too,
/// but without waiting for the save.
pub struct Server {
    addr: SocketAddr,
    log: Arc<metrics::TickLog>,
    stop: Arc<AtomicBool>,
    world: Option<JoinHandle<()>>,
    endpoint: quinn::Endpoint,
    runtime: Option<tokio::runtime::Runtime>,
    notices: Vec<String>,
    capabilities: world::Capabilities,
    zones: Option<zones::ZoneControl>,
    /// To the world thread (travel requests, T4-02).
    control: crossbeam_channel::Sender<game::ToWorld>,
    /// The build's dimensions, sorted by id (their indices on the wire).
    dimensions: Vec<String>,
    /// The instance API, when the build has templates (T4-09).
    instances: Option<instances::InstanceControl>,
}

impl Server {
    /// Loads mod data, opens the world and starts listening.
    pub fn start(config: ServerConfig) -> Result<Self, ServerError> {
        let data = |e: &dyn std::fmt::Display| ServerError::Data(e.to_string());
        let mods = &config.mods;
        // Capabilities first: a binary without one fails before any work.
        mods.check_compiled(capabilities::compiled(), "server")
            .map_err(|e| data(&e))?;
        let b = mods.registry_builder().map_err(|e| data(&e))?;
        let registry = Arc::new(b.build().map_err(|e| data(&e))?);
        // Slots (ADR-0013): each file comes from the one mod that fills the
        // slot. The only dimension so far is the overworld.
        let src = mods
            .read_slot(
                &world::modset::worldgen_slot("overworld"),
                "worldgen/overworld.toml",
            )
            .map_err(|e| data(&e))?;
        let gen_config = WorldgenConfig::from_toml(&src, &registry).map_err(|e| data(&e))?;
        let physics_src = mods
            .read_slot(world::modset::MOVEMENT_SLOT, "movement/profile.toml")
            .map_err(|e| data(&e))?;
        // The build's dimensions (T4-02), checked at start. These are the
        // overworld's physics; other dimensions get theirs below.
        let dimensions = world::dimension::from_mods(mods).map_err(|e| data(&e))?;
        let gravity_scale = dimensions
            .get(world::dimension::OVERWORLD)
            .map_or(1.0, |d| d.physics.player_gravity_scale);
        let physics = PhysicsConfig::from_toml(&physics_src)
            .map_err(|e| data(&e))?
            .with_gravity_scale(gravity_scale);

        // What players download when they lack it (T3-07).
        let repository = Arc::new(modsync::Repository::build(mods).map_err(|e| data(&e))?);
        // Before the world is touched: a build whose mod cannot load changes
        // nothing.
        let mod_runtime =
            mods::ModRuntime::load(mods, config.region_threads, config.mod_cache_dir.clone())
                .map_err(|e| data(&e))?
                .map(Arc::new);

        std::fs::create_dir_all(&config.world_dir)
            .map_err(|e| ServerError::World(e.to_string()))?;
        let mut notices = Vec::new();
        let seed = world_seed(
            &config,
            &generator_id(mods, &gen_config.engine),
            &mut notices,
        )?;
        let subsystems = config
            .subsystems
            .start(&capabilities::SubsystemContext {
                mods,
                world_dir: &config.world_dir,
            })
            .map_err(ServerError::Data)?;
        let active = subsystems.capabilities();
        let zone_control = subsystems.zone_control();
        let bounds = config.bounds;
        let store = WorldStore::open(&config.world_dir, &registry, bounds)
            .map_err(|e| ServerError::World(e.to_string()))?;
        // Dimension indices: the build's dimensions sorted by id (T4-02).
        let dim_index = |id: &str| dimensions.keys().position(|k| k == id).unwrap_or(0) as u8;
        // Instance templates (T4-09) are not worlds of their own.
        let (templates, permanent): (Vec<_>, Vec<_>) =
            dimensions.values().partition(|d| d.instance.is_some());
        if permanent.len() > 1 && !mods.capabilities().contains(world::Capability::Dimensions) {
            return Err(data(&format!(
                "build {} defines {} dimensions ({}); a mod must require the `dimensions` capability",
                mods.build(),
                permanent.len(),
                permanent
                    .iter()
                    .map(|d| d.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if !templates.is_empty() && !mods.capabilities().contains(world::Capability::Instances) {
            return Err(data(&format!(
                "build {}: dimensions {} are instance templates; a mod must require the `instances` capability",
                mods.build(),
                templates
                    .iter()
                    .map(|d| d.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if templates
            .iter()
            .any(|d| d.id == world::dimension::OVERWORLD)
        {
            return Err(data(&"the overworld cannot be an instance template"));
        }
        // Gravity sources and approach zones are the `space` capability (T4-07).
        let spatial: Vec<&str> = dimensions
            .values()
            .filter(|d| !d.transitions.is_empty() || !d.physics.sources.is_empty())
            .map(|d| d.id.as_str())
            .collect();
        if !spatial.is_empty() && !mods.capabilities().contains(world::Capability::Space) {
            return Err(data(&format!(
                "build {}: dimensions {} have gravity sources or approach zones; a mod must require the `space` capability",
                mods.build(),
                spatial.join(", ")
            )));
        }
        let storage = Storage::start(
            store,
            Arc::clone(&registry),
            dim_index(world::dimension::OVERWORLD),
        )
        .map_err(|e| ServerError::World(e.to_string()))?;
        let entity_limits =
            crate::entities::EntityLimits::from_mods(&config.mods).map_err(ServerError::Data)?;
        let overworld_ctx = Arc::new(GenContext::new(seed, gen_config, bounds));
        let mut lod_contexts = vec![(
            dim_index(world::dimension::OVERWORLD),
            Arc::clone(&overworld_ctx),
        )];
        let mut world = World::new(
            WorldSetup {
                registry: Arc::clone(&registry),
                context: overworld_ctx,
                physics,
                dir: config.world_dir.clone(),
                view_distance: config.view_distance.max(2),
                sim_distance: config.sim_distance,
                threads: config.threads,
                region_threads: config.region_threads,
                entity_limits: entity_limits.clone(),
                subsystems,
                dimension: (
                    dim_index(world::dimension::OVERWORLD),
                    world::dimension::OVERWORLD.to_owned(),
                ),
            },
            storage,
        )
        .map_err(ServerError::World)?;
        // The other dimensions (T4-02): each with its own store under
        // `dimensions/<id>/`, generator, bounds and player gravity; fewer
        // threads than the overworld.
        let mut others = Vec::new();
        for (id, def) in dimensions
            .iter()
            .filter(|(id, d)| id.as_str() != world::dimension::OVERWORLD && d.instance.is_none())
        {
            let src = mods
                .read_slot(&def.slot(), &def.generator)
                .map_err(|e| data(&e))?;
            let dim_gen = WorldgenConfig::from_toml(&src, &registry)
                .map_err(|e| data(&format!("dimension {id}: {e}")))?;
            let dir = config.world_dir.join("dimensions").join(id);
            std::fs::create_dir_all(&dir).map_err(|e| ServerError::World(e.to_string()))?;
            let dim_bounds = def.bounds();
            let store = WorldStore::open(&dir, &registry, dim_bounds)
                .map_err(|e| ServerError::World(e.to_string()))?;
            let storage = Storage::start(store, Arc::clone(&registry), dim_index(id))
                .map_err(|e| ServerError::World(e.to_string()))?;
            // Another seed per dimension, derived from the world's.
            let dim_seed = id.bytes().fold(seed ^ 0x9e37_79b9_7f4a_7c15, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            let dim_physics = PhysicsConfig::from_toml(&physics_src)
                .map_err(|e| data(&e))?
                .with_gravity_scale(def.physics.player_gravity_scale);
            let dim_ctx = Arc::new(GenContext::new(dim_seed, dim_gen, dim_bounds));
            lod_contexts.push((dim_index(id), Arc::clone(&dim_ctx)));
            others.push(
                World::new(
                    WorldSetup {
                        registry: Arc::clone(&registry),
                        context: dim_ctx,
                        physics: dim_physics,
                        dir: config.world_dir.clone(),
                        view_distance: config.view_distance.max(2),
                        sim_distance: config.sim_distance,
                        threads: (config.threads / 2).max(1),
                        region_threads: (config.region_threads / 2).max(1),
                        entity_limits: entity_limits.clone(),
                        subsystems: capabilities::Subsystems::default(),
                        dimension: (dim_index(id), id.clone()),
                    },
                    storage,
                )
                .map_err(ServerError::World)?,
            );
        }
        let (world_tx, world_rx) = crossbeam_channel::unbounded();
        let control = world_tx.clone();
        // Instance templates (T4-09): each builds a world over a copy of its
        // template's columns, with one thread of each kind and no LOD.
        let instance_dir = config.world_dir.join(instances::INSTANCES_DIR);
        if instance_dir.exists() {
            // Left by a crash: instances do not outlive their server.
            std::fs::remove_dir_all(&instance_dir)
                .map_err(|e| ServerError::World(e.to_string()))?;
        }
        let mut host = instances::InstanceHost {
            templates: Default::default(),
            max: config.max_instances,
            dir: instance_dir,
        };
        for (id, def) in &dimensions {
            let Some(instance) = def.instance.clone() else {
                continue;
            };
            let src = mods
                .read_slot(&def.slot(), &def.generator)
                .map_err(|e| data(&e))?;
            let dim_gen = WorldgenConfig::from_toml(&src, &registry)
                .map_err(|e| data(&format!("dimension {id}: {e}")))?;
            let template = match &instance.template {
                Some(folder) => Some(
                    mods.provider(&format!("dimensions/{id}.toml"))
                        .ok_or_else(|| data(&format!("dimension {id}: no module defines it")))?
                        .data_dir()
                        .join(folder),
                ),
                None => None,
            };
            let dim_bounds = def.bounds();
            let dim_seed = id.bytes().fold(seed ^ 0x9e37_79b9_7f4a_7c15, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            let context = Arc::new(GenContext::new(dim_seed, dim_gen, dim_bounds));
            let dim_physics = PhysicsConfig::from_toml(&physics_src)
                .map_err(|e| data(&e))?
                .with_gravity_scale(def.physics.player_gravity_scale);
            let dimension = (dim_index(id), id.clone());
            let registry = Arc::clone(&registry);
            let dir = config.world_dir.clone();
            let entity_limits = entity_limits.clone();
            let (view_distance, sim_distance) = (config.view_distance.max(2), config.sim_distance);
            let modes = config.game_modes;
            let mod_runtime = mod_runtime.clone();
            let factory: instances::InstanceFactory = Box::new(move |folder| {
                if let Some(template) = &template {
                    instances::copy_template(template, folder)
                        .map_err(|e| format!("copying the template: {e}"))?;
                } else {
                    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
                }
                let store =
                    WorldStore::open(folder, &registry, dim_bounds).map_err(|e| e.to_string())?;
                let storage = Storage::start(store, Arc::clone(&registry), dimension.0)
                    .map_err(|e| e.to_string())?;
                let mut world = World::new(
                    WorldSetup {
                        registry: Arc::clone(&registry),
                        context: Arc::clone(&context),
                        physics: dim_physics.clone(),
                        dir: dir.clone(),
                        view_distance,
                        sim_distance,
                        threads: 1,
                        region_threads: 1,
                        entity_limits: entity_limits.clone(),
                        subsystems: capabilities::Subsystems::default(),
                        dimension: dimension.clone(),
                    },
                    storage,
                )?;
                world.set_game_modes(modes);
                world.forget_mod_data();
                if let Some(mods) = &mod_runtime {
                    world.set_mods(Arc::clone(mods));
                }
                Ok(world)
            });
            host.templates.insert(
                id.clone(),
                instances::InstanceTemplate {
                    limit: instance.limit as usize,
                    idle_ticks: u64::from(instance.idle_seconds) * u64::from(game::TICK_RATE),
                    spawn: instance.spawn,
                    factory,
                },
            );
        }
        let instance_control =
            (!host.templates.is_empty()).then(|| instances::InstanceControl::new(control.clone()));
        // Moving grids (ADR-0019, T4-03): every dimension runs them with its
        // own physics when the build requires the capability.
        #[cfg(feature = "moving_grids")]
        if mods.capabilities().contains(world::Capability::MovingGrids) {
            let limits = sim::grids::GridLimits::from_mods(mods).map_err(|e| data(&e))?;
            let setup = |id: &str| grids::GridSetup {
                limits,
                physics: dimensions
                    .get(id)
                    .map(|d| d.physics.clone())
                    .unwrap_or_default(),
            };
            world
                .enable_grids(setup(world::dimension::OVERWORLD))
                .map_err(ServerError::World)?;
            for w in &mut others {
                let id = w.dimension().to_owned();
                w.enable_grids(setup(&id)).map_err(ServerError::World)?;
            }
        }
        world.set_test_commands(config.policy.allow_offline);
        for w in &mut others {
            w.set_test_commands(config.policy.allow_offline);
        }
        if let Some(mods) = &mod_runtime {
            world.set_mods(Arc::clone(mods));
            for w in &mut others {
                w.set_mods(Arc::clone(mods));
            }
        }
        let log = Arc::new(metrics::TickLog::default());
        world.set_log(Arc::clone(&log));
        if config.test_walkers > 0 {
            world.spawn_walkers(glam::DVec3::new(8.5, 0.0, 8.5), config.test_walkers, 30.0);
        }

        // Offline mode serves LAN and loopback only (legal.md rule 7), and its
        // clients accept any certificate, so a fresh self-signed one is enough.
        // Real certificates come with online play (stage 3).
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
            .map_err(|e| ServerError::Net(e.to_string()))?;
        let cert = certified.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("net")
            .enable_all()
            .build()
            .map_err(|e| ServerError::Net(e.to_string()))?;
        let endpoint = {
            let _guard = runtime.enter();
            net::server_endpoint(config.listen, cert, key)
                .map_err(|e| ServerError::Net(e.to_string()))?
        };
        let addr = endpoint
            .local_addr()
            .map_err(|e| ServerError::Net(e.to_string()))?;

        // Far LOD (T1-28): tiles for every dimension; the worlds hand it the
        // surfaces of edited columns (T1-43).
        let lod_dims: Vec<u8> = lod_contexts.iter().map(|(d, _)| *d).collect();
        let lod_service = lod::LodService::start(lod_contexts, lod::worker_threads(config.threads));
        // Voxel LOD (T1-59): one pyramid per dimension, fed by the worlds.
        let voxel_lod = voxel_lod::VoxelLodService::start(
            &registry,
            &lod_dims,
            &voxel_lod::VoxelLodStorage {
                memory_limit: config.voxel_lod_memory,
                ..voxel_lod::VoxelLodStorage::in_world(&config.world_dir)
            },
        );
        world.set_voxel_lod(Arc::clone(&voxel_lod));
        let ahead = if config.voxel_lod_ahead < 0 {
            voxel_lod::ahead_radius(config.view_distance)
        } else {
            config.voxel_lod_ahead
        };
        world.set_voxel_lod_ahead(ahead);
        for w in &mut others {
            w.set_voxel_lod(Arc::clone(&voxel_lod));
            // Rings only around the players of that dimension: nobody
            // appears at its spawn, and an empty dimension must not take
            // CPU from play in the other worlds.
            w.set_voxel_lod_ahead_around_players(ahead);
        }
        world.set_lod(Arc::clone(&lod_service));
        world.set_game_modes(config.game_modes);
        for w in &mut others {
            w.set_lod(Arc::clone(&lod_service));
            w.set_game_modes(config.game_modes);
        }
        let dimension_ids: Vec<String> = dimensions.keys().cloned().collect();
        let ctx = Arc::new(ConnContext {
            world: world_tx,
            policy: config.policy,
            server_name: config.server_name.clone(),
            motd: config.motd.clone(),
            block_states: Arc::new(registry.id_table().names),
            capabilities: active.names(),
            mods: repository,
            mod_transfers: tokio::sync::Semaphore::new(conn::MAX_MOD_TRANSFERS),
            lod: Arc::clone(&lod_service),
            voxel_lod: Arc::clone(&voxel_lod),
        });
        let accept = endpoint.clone();
        runtime.spawn(async move {
            while let Some(incoming) = accept.accept().await {
                tokio::spawn(conn::serve(incoming, Arc::clone(&ctx)));
            }
        });
        let stop = Arc::new(AtomicBool::new(false));
        if config.lan_announce && config.policy.allow_offline && lan_private(addr.ip()) {
            start_announcer(addr.port(), config.server_name.clone(), Arc::clone(&stop));
        }
        let world_stop = Arc::clone(&stop);
        let commands = config.policy.allow_offline;
        let dir = config.world_dir.clone();
        let world = std::thread::Builder::new()
            .name("world".into())
            .spawn(move || {
                if others.is_empty() && host.templates.is_empty() {
                    world.run(world_rx, world_stop);
                } else {
                    let mut worlds = vec![world];
                    worlds.extend(others);
                    node::Node::new(worlds, dir, commands)
                        .with_transitions(&dimensions)
                        .with_instances(host)
                        .run(world_rx, world_stop);
                }
            })
            .map_err(|e| ServerError::World(e.to_string()))?;
        Ok(Self {
            addr,
            log,
            stop,
            world: Some(world),
            endpoint,
            runtime: Some(runtime),
            notices,
            capabilities: active,
            zones: zone_control,
            control,
            dimensions: dimension_ids,
            instances: instance_control,
        })
    }

    /// The instance API (T4-09), when the build has instance templates.
    #[must_use]
    pub fn instances(&self) -> Option<&instances::InstanceControl> {
        self.instances.as_ref()
    }

    /// The build's dimensions, sorted by id: a dimension's position here is
    /// its index on the wire (`Spawn::dimension`).
    #[must_use]
    pub fn dimensions(&self) -> &[String] {
        &self.dimensions
    }

    /// Asks the world thread to move a player to another dimension (T4-02),
    /// at `pos` or high above the same x and z. Errors (unknown dimension,
    /// player not spawned) reach the player as a server chat line.
    pub fn travel(&self, player_id: &str, dimension: &str, pos: Option<[f64; 3]>) {
        let _ = self.control.send(game::ToWorld::Travel {
            id: player_id.to_owned(),
            dimension: dimension.to_owned(),
            pos,
        });
    }

    /// The mods' time per region and their health, from the world thread
    /// (T3-03). `None` if it does not answer within a second.
    #[must_use]
    pub fn mod_profile(&self) -> Option<Vec<String>> {
        let (reply, lines) = crossbeam_channel::bounded(1);
        self.control.send(game::ToWorld::ModProfile(reply)).ok()?;
        lines.recv_timeout(Duration::from_secs(1)).ok()
    }

    /// Compiles the component files of the mods again, one or all, and runs
    /// the new code from a later tick; component values are kept.
    pub fn reload_mods(&self, id: Option<String>) {
        let _ = self.control.send(game::ToWorld::ReloadMods(id));
    }

    /// Things worth telling the operator about the world at start (a slot
    /// provider changed since the last run).
    #[must_use]
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// The capabilities whose subsystems run (the build's, ADR-0018).
    #[must_use]
    pub fn capabilities(&self) -> world::Capabilities {
        self.capabilities
    }

    /// The zone API (T4-08), when the build runs the `zones` capability.
    #[must_use]
    pub fn zones(&self) -> Option<&zones::ZoneControl> {
        self.zones.as_ref()
    }

    /// Tick records of the world thread (metrics).
    #[must_use]
    pub fn tick_log(&self) -> Arc<metrics::TickLog> {
        Arc::clone(&self.log)
    }

    /// The address the server listens on (useful with port 0).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Kicks everyone, saves players and edited columns, and stops.
    pub fn shutdown(mut self) {
        self.stop_now();
    }

    fn stop_now(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.world.take() {
            let _ = w.join();
        }
        if let Some(rt) = self.runtime.take() {
            // Let the kicks reach the clients, then close.
            rt.block_on(async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                self.endpoint.close(0u32.into(), b"server stopped");
            });
            rt.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop_now();
    }
}

#[cfg(test)]
mod seed_tests {
    #[test]
    fn big_seeds_survive_toml() {
        let text = toml::to_string(&super::WorldMeta {
            seed: u64::MAX,
            generator: None,
            slots: Default::default(),
            capabilities: vec!["zones".into()],
        })
        .expect("encode");
        let back: super::WorldMeta = toml::from_str(&text).expect("decode");
        assert_eq!(back.seed, u64::MAX, "{text}");
    }
}
