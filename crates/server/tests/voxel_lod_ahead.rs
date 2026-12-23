//! T1-59 (step 4b follow-up): generation ahead for the voxel LOD rings in
//! every dimension of a server.
//!
//! The overworld generates its rings around the spawn. Another dimension
//! generates only around the players in it: players arrive there where they
//! were or above the same x and z, never at the spawn, and rings around an
//! empty dimension's spawn would be a second generated area the size of the
//! overworld's that nobody sees, on a job pool with the same thread priority
//! as play in the other worlds.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use auth::AdmissionPolicy;
use crossbeam_channel::Receiver;
use glam::DVec3;
use server::game::{ToConn, ToWorld, World, WorldSetup};
use server::node::Node;
use server::storage::Storage;
use server::voxel_lod::{FOOTPRINT_COLUMNS, VoxelLodService, VoxelLodStorage};
use server::{Server, ServerConfig};
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::storage::WorldStore;
use world::{ColumnPos, ModSet, Registry, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

/// Rings of this many columns around each centre: the footprint it stands
/// in and the two rings of footprints around it.
const RADIUS: i32 = 20;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-voxel-ahead-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

/// Whether the level-4 section over the footprint `(fx, fz)` of dimension
/// `d` is served: every one of its 16 × 16 columns arrived, and it holds a
/// block or an emitter.
fn served(lod: &VoxelLodService, d: u8, footprint: (i32, i32)) -> bool {
    (-1..=1).any(|y| lod.section((d, 4, (footprint.0, y, footprint.1))).is_some())
}

/// Ticks the node until `done`; panics after `secs`.
fn tick_until(
    node: &mut Node,
    inbox: &Receiver<ToWorld>,
    secs: u64,
    what: &str,
    mut done: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        assert!(node.tick(inbox), "the node stopped");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Ticks the node for `how_long`.
fn tick_for(node: &mut Node, inbox: &Receiver<ToWorld>, how_long: Duration) {
    let deadline = Instant::now() + how_long;
    while Instant::now() < deadline {
        assert!(node.tick(inbox), "the node stopped");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn world(dir: &Path, dimension: (u8, &str), registry: &Arc<Registry>) -> World {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let ctx = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(
            &mods.read("worldgen/overworld.toml").expect("gen"),
            registry,
        )
        .expect("gen"),
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics");
    let store = WorldStore::open(dir, registry, WorldBounds::default()).expect("store");
    let storage = Storage::start(store, Arc::clone(registry), dimension.0).expect("storage");
    World::new(
        WorldSetup {
            registry: Arc::clone(registry),
            context: ctx,
            physics,
            dir: dir.to_path_buf(),
            view_distance: 2,
            sim_distance: 2,
            threads: 2,
            region_threads: 1,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (dimension.0, dimension.1.to_owned()),
        },
        storage,
    )
    .expect("world")
}

#[test]
fn another_dimension_generates_rings_only_around_its_players() {
    let dir = temp("node");
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let registry = Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    );
    let lod = VoxelLodService::start(&registry, &[0, 1], &VoxelLodStorage::memory());
    let mut worlds = vec![
        world(&dir, (0, world::dimension::OVERWORLD), &registry),
        world(
            &dir.join("dimensions").join("other"),
            (1, "other"),
            &registry,
        ),
    ];
    worlds[0].set_voxel_lod(Arc::clone(&lod));
    worlds[0].set_voxel_lod_ahead(RADIUS);
    worlds[1].set_voxel_lod(Arc::clone(&lod));
    worlds[1].set_voxel_lod_ahead_around_players(RADIUS);
    let (tx, inbox) = crossbeam_channel::unbounded();
    let mut node = Node::new(worlds, dir.clone(), false);
    let mut keep: Vec<UnboundedReceiver<ToConn>> = Vec::new();

    // With nobody in the server the overworld still generates its rings
    // around the spawn ...
    tick_until(&mut node, &inbox, 120, "the overworld's rings", || {
        served(&lod, 0, (0, 0))
    });
    // ... and the other dimension does not: as long again as the overworld
    // needed for its first footprint would have been enough for its own.
    tick_for(&mut node, &inbox, Duration::from_secs(3));
    assert!(
        !served(&lod, 1, (0, 0)),
        "an empty dimension generates no rings around its spawn"
    );

    // A player far from that dimension's spawn gets rings around them.
    let far = ColumnPos { x: 250, z: 250 };
    let footprint = (far.x / FOOTPRINT_COLUMNS, far.z / FOOTPRINT_COLUMNS);
    let (out, rx) = unbounded_channel();
    keep.push(rx);
    let at = |c: ColumnPos| DVec3::new(c.x as f64 * 16.0 + 8.5, 120.0, c.z as f64 * 16.0 + 8.5);
    node.insert_player_for_test("far", "other", at(far), out);
    tick_until(
        &mut node,
        &inbox,
        120,
        "the rings around the player in the other dimension",
        || served(&lod, 1, footprint),
    );
    assert_ne!(footprint, (0, 0));
    assert!(
        !served(&lod, 1, (0, 0)),
        "the spawn of that dimension still has no rings"
    );

    drop(node);
    drop(tx);
    let _ = std::fs::remove_dir_all(dir);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read_dir").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            std::fs::copy(&path, &target).expect("copy");
        }
    }
}

/// The source tree's mods plus one that defines a second dimension,
/// `other`, generated like the overworld.
fn mods_root() -> PathBuf {
    let root = temp("mods");
    copy_dir(&world::modset::source_tree().0, &root);
    let dim = root.join("dims_ahead_test");
    std::fs::create_dir_all(dim.join("data").join("dimensions")).expect("mkdir");
    std::fs::create_dir_all(dim.join("data").join("worldgen")).expect("mkdir");
    std::fs::write(
        dim.join("mod.toml"),
        "[mod]\nid = \"dims_ahead_test\"\nversion = \"0.1.0\"\n\
         provides = [\"worldgen:other\"]\n\n[dependencies]\ncore = \"^0.1\"\n\n\
         [requires]\ncapabilities = [\"dimensions\"]\n",
    )
    .expect("mod");
    let source = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    std::fs::write(
        dim.join("data").join("dimensions").join("other.toml"),
        "id = \"other\"\ngenerator = \"worldgen/other.toml\"\n",
    )
    .expect("dimension");
    std::fs::write(
        dim.join("data").join("worldgen").join("other.toml"),
        source.read("worldgen/overworld.toml").expect("gen"),
    )
    .expect("generator");
    root
}

/// The level-4 footprints (`x`, `z`) whose section groups are saved for
/// the dimension of index `d`.
fn saved_footprints(dir: &Path, d: u8) -> Vec<(i32, i32)> {
    let Ok(entries) = std::fs::read_dir(dir.join("lod_voxels").join(format!("dim{d}"))) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let stem = e.file_name().to_str()?.strip_suffix(".vox")?.to_owned();
            let mut parts = stem.split('.').map(str::parse::<i32>);
            match (parts.next()?, parts.next()?, parts.next()?) {
                (Ok(x), Ok(_y), Ok(z)) => Some((x, z)),
                _ => None,
            }
        })
        .collect()
}

/// T1-59 step 4b follow-up, through `Server::start`: a dimension nobody is
/// in saves no rings around its spawn, while the overworld saves its own.
/// The radius is the default one, 16 times the view distance (32 columns at
/// view 2).
#[test]
fn a_server_keeps_an_empty_dimension_from_generating_rings() {
    let root = mods_root();
    let mods = ModSet::resolve(
        "dims_ahead",
        &["core", "movement", "overworld", "dims_ahead_test"],
        &root,
    )
    .expect("build");
    assert_eq!(
        world::dimension::from_mods(&mods)
            .expect("dimensions")
            .len(),
        2
    );
    let dir = temp("server");
    let mut config = ServerConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        AdmissionPolicy {
            allow_offline: true,
        },
        dir.clone(),
        mods,
    );
    config.seed = Some(7);
    config.view_distance = 2;
    config.threads = 2;
    assert_eq!(config.voxel_lod_ahead, server::VOXEL_LOD_AHEAD_AUTO);
    let server = Server::start(config).expect("server starts");
    assert_eq!(server.dimensions(), ["other", "overworld"]);
    // A dimension's index on the wire is its place in that list.
    let index = |id: &str| {
        u8::try_from(
            server
                .dimensions()
                .iter()
                .position(|d| d == id)
                .expect("dimension of the build"),
        )
        .expect("index")
    };
    let (empty, overworld) = (index("other"), index(world::dimension::OVERWORLD));
    assert_ne!(empty, overworld);

    // The columns kept live around every spawn (5 × 5) lie in exactly four
    // level-1 groups, `-1..=0 × -1..=0`; more saved footprints mean rings.
    // Wait for twice as many in the overworld, so that the other dimension,
    // which has fewer threads, is well past four if it generates rings too.
    const SPAWN_GROUPS: usize = 4;
    let deadline = Instant::now() + Duration::from_secs(120);
    while saved_footprints(&dir, overworld).len() <= 2 * SPAWN_GROUPS {
        assert!(
            Instant::now() < deadline,
            "the overworld's rings around its spawn were not saved"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // Groups are written at most once a second: give the other dimension
    // time to write its own.
    std::thread::sleep(Duration::from_secs(3));
    server.shutdown();
    let empty = saved_footprints(&dir, empty);
    assert!(
        empty.len() == SPAWN_GROUPS,
        "an empty dimension has only the sections of the spawn's own columns: {empty:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(root);
}

/// T1-59: how fast the rings are generated ahead, for the record. A server
/// of the default view distance (the default radius: 192 columns) with the
/// single-player game's three threads and nobody in it: the level-4
/// footprints around the spawn are generated nearest first, 256 columns
/// each, and a footprint's section groups are saved once its first column
/// is in. Prints how many were touched after how long, and the rate in
/// columns per second; asserts only that the first sixteen come within
/// 30 s.
#[test]
fn rings_are_generated_ahead_at_a_measured_rate() {
    let dir = temp("rate");
    let mut config = ServerConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        AdmissionPolicy {
            allow_offline: true,
        },
        dir.clone(),
        world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build"),
    );
    config.seed = Some(7);
    config.view_distance = server::DEFAULT_VIEW_DISTANCE;
    config.threads = 3;
    let server = Server::start(config).expect("server starts");
    let start = Instant::now();
    let (mut stamps, mut first_16) = (Vec::new(), None);
    let mut footprints = 0usize;
    while footprints < 64 && start.elapsed() < Duration::from_secs(60) {
        let n = saved_footprints(&dir, 0).len();
        if n != footprints {
            footprints = n;
            stamps.push((start.elapsed().as_secs_f32(), n));
            if first_16.is_none() && n >= 16 {
                first_16 = Some(start.elapsed());
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let elapsed = start.elapsed();
    let columns =
        footprints * usize::try_from(FOOTPRINT_COLUMNS * FOOTPRINT_COLUMNS).unwrap_or(256);
    println!(
        "generation ahead, default view (radius 192 columns), 3 threads, nobody in the world: {footprints} level-4 footprints touched nearest first (about {columns} columns) in {elapsed:.1?}, about {:.0} columns/s; footprints by second {stamps:?}",
        f64::from(columns as u32) / elapsed.as_secs_f64()
    );
    assert!(
        first_16.is_some_and(|t| t < Duration::from_secs(30)),
        "16 footprints (4,096 columns) within 30 s: {stamps:?}"
    );
    server.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
