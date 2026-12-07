//! T4-07: space and planets (capability `space`, `dimensions.md` "Space").
//!
//! A grid lifts off planet `alpha`, enters its approach zone and arrives in
//! `space`; a gravity source pulls it into the approach zone of planet
//! `beta`, where it arrives with its velocity and falls under beta's
//! gravity. Players go through the same zones.
#![cfg(feature = "moving_grids")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec3, Vec3};
use server::game::{ToConn, ToWorld, World, WorldSetup};
use server::grids::GridSetup;
use server::node::Node;
use server::storage::Storage;
use sim::grids::{Grid, GridId, GridLimits};
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::Registry;
use world::coords::BlockPos;
use world::dimension::DimensionDef;
use world::storage::WorldStore;
use worldgen::{GenContext, WorldgenConfig};

const ALPHA: &str = r#"
id = "alpha"
generator = "worldgen/overworld.toml"
[[transition]]
min = [-1000.0, 290.0, -1000.0]
max = [1000.0, 400.0, 1000.0]
to = "space"
at = [8.0, 250.0, 8.0]
"#;

/// No uniform gravity, no air, players float; a planet at z = 300 pulls
/// towards +z, and beta's approach zone lies in front of it.
const SPACE: &str = r#"
id = "space"
generator = "worldgen/overworld.toml"
sky = "fixed"
[physics]
gravity = [0.0, 0.0, 0.0]
player_gravity_scale = 0.0
pressure = 0.0
[[physics.sources]]
center = [8.0, 250.0, 300.0]
radius = 100.0
surface_gravity = 30.0
[[transition]]
min = [-1000.0, -1000.0, 60.0]
max = [1000.0, 1000.0, 200.0]
to = "beta"
at = [8.0, 260.0, 8.0]
"#;

const BETA: &str = r#"
id = "beta"
generator = "worldgen/overworld.toml"
"#;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-space-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn registry() -> Arc<Registry> {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    )
}

fn world(dir: &Path, index: u8, def: &DimensionDef, registry: &Arc<Registry>) -> World {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let gen_src = mods.read("worldgen/overworld.toml").expect("gen");
    let bounds = def.bounds();
    let ctx = Arc::new(GenContext::new(
        7 + u64::from(index),
        WorldgenConfig::from_toml(&gen_src, registry).expect("gen"),
        bounds,
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics")
        .with_gravity_scale(def.physics.player_gravity_scale);
    let store_dir = dir.join("dimensions").join(&def.id);
    std::fs::create_dir_all(&store_dir).expect("dir");
    let store = WorldStore::open(&store_dir, registry, bounds).expect("store");
    let storage = Storage::start(store, Arc::clone(registry), index).expect("storage");
    let mut w = World::new(
        WorldSetup {
            registry: Arc::clone(registry),
            context: ctx,
            physics,
            dir: dir.to_path_buf(),
            view_distance: 4,
            sim_distance: 3,
            threads: 1,
            region_threads: 1,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (index, def.id.clone()),
        },
        storage,
    )
    .expect("world");
    w.enable_grids(GridSetup {
        limits: GridLimits::default(),
        physics: def.physics.clone(),
    })
    .expect("grids");
    w
}

fn stone_cube(registry: &Registry, at: DVec3) -> Grid {
    let stone = registry.state_id("core:stone").expect("stone");
    let mut g = Grid::new(GridId(0));
    for x in 0..2 {
        for y in 0..2 {
            for z in 0..2 {
                g.set_block(BlockPos::new(x, y, z), stone, registry)
                    .expect("fits");
            }
        }
    }
    g.pose.position = at;
    g
}

struct Space {
    node: Node,
    inbox: crossbeam_channel::Receiver<ToWorld>,
    _tx: crossbeam_channel::Sender<ToWorld>,
    _rx: Vec<UnboundedReceiver<ToConn>>,
}

impl Space {
    fn index(&self, dimension: &str) -> usize {
        self.node
            .dimensions()
            .iter()
            .position(|d| d == dimension)
            .expect("dimension")
    }

    fn world(&mut self, dimension: &str) -> &mut World {
        let i = self.index(dimension);
        &mut self.node.worlds_mut()[i]
    }

    fn tick(&mut self) {
        assert!(self.node.tick(&self.inbox));
        std::thread::sleep(Duration::from_millis(2));
    }

    /// Ticks, running `each` first, until `done`; panics after `secs`.
    fn until(
        &mut self,
        secs: u64,
        what: &str,
        mut each: impl FnMut(&mut Self),
        mut done: impl FnMut(&Self) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            each(self);
            self.tick();
        }
    }
}

#[test]
fn a_grid_flies_from_a_planet_through_space_to_another_planet() {
    let dir = temp("trip");
    let registry = registry();
    let defs: BTreeMap<String, DimensionDef> = [ALPHA, SPACE, BETA]
        .iter()
        .map(|src| {
            let d = DimensionDef::from_toml(src).expect("dimension");
            (d.id.clone(), d)
        })
        .collect();
    // The order of the build's dimensions (sorted by id), as the server does.
    let worlds: Vec<World> = defs
        .values()
        .enumerate()
        .map(|(i, d)| world(&dir, i as u8, d, &registry))
        .collect();
    let (tx, inbox) = crossbeam_channel::unbounded();
    let mut s = Space {
        node: Node::new(worlds, dir.clone(), false).with_transitions(&defs),
        inbox,
        _tx: tx,
        _rx: Vec::new(),
    };
    let (out, rx) = unbounded_channel();
    s._rx.push(rx);
    s.node
        .insert_player_for_test("pilot", "alpha", DVec3::new(8.5, 200.0, 8.5), out);

    // Alpha: a 2 × 2 × 2 stone grid lifts off with three times its weight.
    let grid = stone_cube(&registry, DVec3::new(7.0, 230.0, 7.0));
    let mass = grid.mass().props().expect("mass").mass as f32;
    let id = s.world("alpha").insert_grid(grid).expect("insert");
    let lift = Vec3::new(0.0, 3.0 * 9.8 * mass, 0.0);
    s.until(
        90,
        "the grid to leave alpha",
        |s| {
            let w = s.world("alpha");
            w.apply_grid_force(id, Vec3::splat(1.0), lift);
            // The pilot hovers under it so its region simulates it.
            w.teleport_for_test("pilot", DVec3::new(8.5, 200.0, 8.5));
        },
        |s| !s.node.grid_travels().is_empty(),
    );
    let leg = s.node.grid_travels()[0].clone();
    assert_eq!(leg.from, ("alpha".to_owned(), id.0));
    assert_eq!(leg.to.0, "space");
    let in_space = GridId(leg.to.1);
    assert!(s.world("alpha").grid_info(id).is_none(), "gone from alpha");
    let info = s.world("space").grid_info(in_space).expect("in space");
    let rising = info.velocity.linear.y;
    assert!(rising > 1.0, "keeps its velocity: {info:?}");

    // The pilot follows through the same zone: it arrives in space.
    s.world("alpha")
        .teleport_for_test("pilot", DVec3::new(8.5, 300.0, 8.5));
    s.tick();
    assert_eq!(s.node.player_dimension("pilot"), Some("space"));

    // Space: no gravity of its own; the source at z = 300 pulls the grid
    // into beta's zone (z ≥ 60). The pilot keeps next to it.
    s.until(
        120,
        "the source to pull the grid into beta's zone",
        |s| {
            let w = s.world("space");
            if let Some(i) = w.grid_info(in_space) {
                let p = i.pose.position;
                w.teleport_for_test("pilot", DVec3::new(p.x, p.y - 8.0, p.z));
            }
        },
        |s| s.node.grid_travels().len() == 2,
    );
    let leg = s.node.grid_travels()[1].clone();
    assert_eq!(leg.from, ("space".to_owned(), in_space.0));
    assert_eq!(leg.to.0, "beta");
    let in_beta = GridId(leg.to.1);
    let info = s.world("beta").grid_info(in_beta).expect("on beta");
    assert!(
        info.velocity.linear.z > 1.0,
        "arrives moving towards where the source pulled it: {info:?}"
    );
    let arrived = info.pose.position;
    assert!(
        (arrived.y - 259.0).abs() < 1.0,
        "center at the zone's arrival point: {arrived}"
    );

    // Beta: the pilot comes along; the grid falls under beta's gravity.
    let pilot_at = s.world("space").player_pos("pilot").expect("pilot");
    s.world("space")
        .teleport_for_test("pilot", DVec3::new(pilot_at.x, pilot_at.y, 100.0));
    s.tick();
    assert_eq!(s.node.player_dimension("pilot"), Some("beta"));
    s.until(
        90,
        "the grid to fall on beta",
        |s| {
            let w = s.world("beta");
            if let Some(i) = w.grid_info(in_beta) {
                let p = i.pose.position;
                w.teleport_for_test("pilot", DVec3::new(p.x, 240.0, p.z));
            }
        },
        |s| {
            s.node.worlds()[s.index("beta")]
                .grid_info(in_beta)
                .is_some_and(|i| i.pose.position.y < arrived.y - 5.0)
        },
    );
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shipped_builds_have_no_space_data_and_test_zones_do_not_bounce() {
    // A build whose dimensions declare sources or zones must require
    // `space` (checked at server start); the shipped builds have neither.
    for build in ["classic", "classic_plus"] {
        let mods = world::modset::source_build(build).expect("build");
        let dims = world::dimension::from_mods(&mods).expect("dimensions");
        assert!(
            dims.values()
                .all(|d| d.transitions.is_empty() && d.physics.sources.is_empty())
        );
    }
    // An arrival inside the target's own zone would bounce back and forth.
    let a = DimensionDef::from_toml(ALPHA).expect("alpha");
    let s = DimensionDef::from_toml(SPACE).expect("space");
    assert!(!s.transitions[0].contains(a.transitions[0].at));
}
