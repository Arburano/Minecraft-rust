//! T4-03 part 2: moving grids on the real server world (capability
//! `moving_grids`, ADR-0019).
//!
//! - A grid near a player is simulated in the player's region against the
//!   generated terrain, waits for that terrain to load, and comes to rest on
//!   it.
//! - Grids follow the territories: dormant far from players, woken when a
//!   player comes near, dormant again when the player leaves; the grid store
//!   brings them back after a restart.
//! - A grid near a player occupies its swept bounds plus 2 columns in the
//!   partition, so it merges the regions of two players it lies between.
#![cfg(feature = "moving_grids")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::DVec3;
use server::game::{ToConn, ToWorld, World, WorldSetup};
use server::grids::GridSetup;
use server::storage::Storage;
use sim::grids::{Grid, GridId, GridLimits, GridState, ship_fixture};
use sim::physics::PhysicsConfig;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use world::coords::BlockPos;
use world::dimension::DimensionPhysics;
use world::storage::WorldStore;
use world::{Registry, WorldBounds};
use worldgen::{GenContext, WorldgenConfig};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("server-grids-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

fn world(dir: &Path, view: i32, sim: i32) -> World {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    let registry = Arc::new(
        mods.registry_builder()
            .expect("blocks")
            .build()
            .expect("registry"),
    );
    let gen_src = mods.read("worldgen/overworld.toml").expect("gen");
    let ctx = Arc::new(GenContext::new(
        7,
        WorldgenConfig::from_toml(&gen_src, &registry).expect("gen"),
        WorldBounds::default(),
    ));
    let physics = PhysicsConfig::from_toml(&mods.read("movement/profile.toml").expect("physics"))
        .expect("physics");
    let store = WorldStore::open(dir, &registry, WorldBounds::default()).expect("store");
    let storage = Storage::start(store, Arc::clone(&registry), 0).expect("storage");
    let mut w = World::new(
        WorldSetup {
            registry,
            context: ctx,
            physics,
            dir: dir.to_path_buf(),
            view_distance: view,
            sim_distance: sim,
            threads: 2,
            region_threads: 2,
            entity_limits: Default::default(),
            subsystems: Default::default(),
            dimension: (0, world::dimension::OVERWORLD.to_owned()),
        },
        storage,
    )
    .expect("world");
    w.enable_grids(GridSetup {
        limits: GridLimits::default(),
        physics: DimensionPhysics::default(),
    })
    .expect("grids");
    w
}

fn registry() -> Registry {
    let mods = world::modset::source_build(world::modset::DEFAULT_BUILD).expect("build");
    mods.registry_builder()
        .expect("blocks")
        .build()
        .expect("registry")
}

fn stone_cube(n: i32, at: DVec3) -> Grid {
    let reg = registry();
    let stone = reg.state_id("core:stone").expect("stone");
    let mut g = Grid::new(GridId(0));
    for x in 0..n {
        for y in 0..n {
            for z in 0..n {
                g.set_block(BlockPos::new(x, y, z), stone, &reg)
                    .expect("fits");
            }
        }
    }
    g.pose.position = at;
    g
}

struct Game {
    w: World,
    inbox: crossbeam_channel::Receiver<ToWorld>,
    _tx: crossbeam_channel::Sender<ToWorld>,
    _rx: Vec<UnboundedReceiver<ToConn>>,
}

impl Game {
    fn new(w: World) -> Self {
        let (tx, inbox) = crossbeam_channel::unbounded();
        Self {
            w,
            inbox,
            _tx: tx,
            _rx: Vec::new(),
        }
    }

    fn player(&mut self, id: &str, pos: DVec3) {
        let (tx, rx) = unbounded_channel();
        self._rx.push(rx);
        self.w.insert_player_for_test(id, pos, tx);
    }

    fn tick(&mut self) {
        assert!(self.w.tick(&self.inbox));
        std::thread::sleep(Duration::from_millis(2));
    }

    /// Ticks until `done` holds; panics after `secs` seconds.
    fn until(&mut self, secs: u64, what: &str, mut done: impl FnMut(&World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while !done(&self.w) {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            self.tick();
        }
    }
}

#[test]
fn a_grid_near_a_player_waits_for_terrain_then_rests_on_it() {
    let dir = temp("rest");
    let mut g = Game::new(world(&dir, 4, 3));
    g.player("alice", DVec3::new(8.5, 140.0, 8.5));
    let id =
        g.w.insert_grid(stone_cube(3, DVec3::new(20.0, 170.0, 20.0)))
            .expect("insert");
    // Woken into alice's region at the next tick; held until terrain loads.
    g.tick();
    let info = g.w.grid_info(id).expect("grid");
    assert!(info.region.is_some(), "simulated in a region: {info:?}");
    assert_eq!(
        info.state,
        Some(GridState::Waiting),
        "terrain is not loaded yet"
    );
    g.until(60, "the grid to rest", |w| {
        w.grid_info(id)
            .is_some_and(|i| i.state == Some(GridState::Sleeping))
    });
    let info = g.w.grid_info(id).expect("grid");
    let y = info.pose.position.y;
    assert!(
        y > f64::from(WorldBounds::default().min_y()) && y < 160.0,
        "rests on generated terrain, not in the void: {info:?}"
    );
    assert!(info.velocity.linear.length() < 0.1, "{info:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn grids_follow_players_go_dormant_and_survive_a_restart() {
    let dir = temp("follow");
    let mut g = Game::new(world(&dir, 4, 3));
    g.player("bob", DVec3::new(8.5, 140.0, 8.5));
    let far = DVec3::new(2000.0, 150.0, 8.0);
    let id = g.w.insert_grid(stone_cube(2, far)).expect("insert");
    for _ in 0..5 {
        g.tick();
    }
    assert_eq!(
        g.w.grid_info(id).expect("grid").region,
        None,
        "dormant far away"
    );
    assert_eq!(
        g.w.grid_info(id).expect("grid").pose.position,
        far,
        "not simulated"
    );

    // Bob flies over: the grid wakes, waits for terrain, then falls.
    g.w.teleport_for_test("bob", DVec3::new(2000.5, 150.0, 8.5));
    g.until(60, "the grid to fall", |w| {
        w.grid_info(id)
            .is_some_and(|i| i.region.is_some() && i.pose.position.y < 149.0)
    });

    // Bob leaves: the grid is dormant again, where it was.
    g.w.teleport_for_test("bob", DVec3::new(8.5, 140.0, 8.5));
    g.until(10, "the grid to go dormant", |w| {
        w.grid_info(id).is_some_and(|i| i.region.is_none())
    });
    let saved = g.w.grid_info(id).expect("grid");
    g.w.autosave_now();
    drop(g);

    let mut g = Game::new(world(&dir, 4, 3));
    assert_eq!(g.w.grid_ids(), vec![id], "the grid store brought it back");
    let back = g.w.grid_info(id).expect("grid");
    assert!((back.pose.position - saved.pose.position).length() < 1e-9);
    assert_eq!(back.blocks, 8);
    g.player("bob", DVec3::new(8.5, 140.0, 8.5));
    let second = g.w.insert_grid(stone_cube(1, DVec3::ZERO)).expect("insert");
    assert!(second.0 > id.0, "fresh ids continue after the saved ones");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_grid_between_two_players_merges_their_regions() {
    let dir = temp("merge");
    let reg = registry();
    let stone = reg.state_id("core:stone").expect("stone");
    // Sim 3: areas of radius 4 columns. Players 12 columns apart: separate.
    let mut g = Game::new(world(&dir, 6, 3));
    g.player("a", DVec3::new(8.5, 140.0, 8.5));
    g.player("b", DVec3::new(12.0 * 16.0 + 8.5, 140.0, 8.5));
    g.tick();
    let with_players = |w: &World| w.regions().iter().filter(|(_, p)| !p.is_empty()).count();
    assert_eq!(with_players(&g.w), 2);
    // A 24-block ship over columns 3..=5, inside a's territory: its occupied
    // area (radius 1 + 2) touches b's.
    let mut ship = ship_fixture(GridId(0), stone, &reg);
    ship.pose.position = DVec3::new(60.0, 160.0, 4.0);
    let id = g.w.insert_grid(ship).expect("insert");
    g.tick();
    g.tick();
    assert_eq!(with_players(&g.w), 1, "{:?}", g.w.regions());
    assert!(g.w.grid_info(id).expect("grid").region.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The blocks of a 12×8×12 box from `lo`.
fn blocks_around(w: &World, lo: BlockPos) -> Vec<Option<world::BlockStateId>> {
    let mut out = Vec::new();
    for x in 0..12 {
        for y in 0..8 {
            for z in 0..12 {
                out.push(w.block_at(BlockPos::new(lo.x + x, lo.y + y, lo.z + z)));
            }
        }
    }
    out
}

/// An L-shaped structure of nine blocks, its corner at `at`.
fn corner(at: DVec3) -> Grid {
    let reg = registry();
    let stone = reg.state_id("core:stone").expect("stone");
    let mut g = Grid::new(GridId(0));
    for x in 0..5 {
        g.set_block(BlockPos::new(x, 0, 0), stone, &reg)
            .expect("fits");
    }
    for z in 1..5 {
        g.set_block(BlockPos::new(0, 0, z), stone, &reg)
            .expect("fits");
    }
    g.pose.position = at;
    g
}

#[test]
fn assembly_and_disassembly_leave_the_world_identical_and_grids_split() {
    let dir = temp("assemble");
    let reg = registry();
    let stone = reg.state_id("core:stone").expect("stone");
    let mut g = Game::new(world(&dir, 4, 3));
    g.player("alice", DVec3::new(8.5, 200.0, 8.5));
    let seed = BlockPos::new(2, 200, 2);
    let lo = BlockPos::new(0, 198, 0);
    g.until(60, "the columns around the player", |w| {
        w.block_at(lo).is_some() && w.block_at(BlockPos::new(11, 198, 11)).is_some()
    });
    // Put a structure into the world by taking a grid apart there.
    let first =
        g.w.insert_grid(corner(DVec3::new(2.0, 200.0, 2.0)))
            .expect("insert");
    g.w.disassemble_grid(first).expect("disassemble");
    assert!(g.w.grid_ids().is_empty());
    assert_eq!(g.w.block_at(seed), Some(stone));
    g.tick();
    let before = blocks_around(&g.w, lo);

    // Assembly takes the blocks out of the world, disassembly puts them back.
    let glue = |s: world::BlockStateId| s == stone;
    let id = g.w.assemble_grid(seed, &glue).expect("assemble");
    assert_eq!(g.w.grid(id).expect("grid").block_count(), 9);
    assert_eq!(g.w.block_at(seed), Some(world::BlockStateId::AIR));
    g.w.disassemble_grid(id).expect("disassemble");
    g.tick();
    assert_eq!(blocks_around(&g.w, lo), before);

    // An occupied target refuses and changes nothing.
    let in_the_way =
        g.w.insert_grid(corner(DVec3::new(2.0, 200.0, 2.0)))
            .expect("insert");
    let err = g.w.disassemble_grid(in_the_way).expect_err("occupied");
    assert!(err.contains("occupied"), "{err}");
    assert!(g.w.grid(in_the_way).is_some());
    assert_eq!(blocks_around(&g.w, lo), before);
    g.w.remove_grid(in_the_way);
    assert!(
        g.w.assemble_grid(BlockPos::new(2, 205, 2), &glue).is_err(),
        "air is no seed"
    );

    // Breaking the corner block makes two grids of four.
    let id = g.w.assemble_grid(seed, &glue).expect("assemble");
    let parts =
        g.w.set_grid_block(id, BlockPos::new(0, 0, 0), world::BlockStateId::AIR)
            .expect("break");
    assert_eq!(parts.len(), 1);
    assert_eq!(g.w.grid(id).expect("grid").block_count(), 4);
    assert_eq!(g.w.grid(parts[0]).expect("grid").block_count(), 4);

    // The player was told about the changes.
    let mut told = 0;
    while let Ok(msg) = g._rx[0].try_recv() {
        if let ToConn::Event(protocol::ServerEvent::BlockChanges { changes, .. }) = msg {
            told += changes.len();
        }
    }
    g.tick();
    while let Ok(msg) = g._rx[0].try_recv() {
        if let ToConn::Event(protocol::ServerEvent::BlockChanges { changes, .. }) = msg {
            told += changes.len();
        }
    }
    assert!(told > 0, "no block changes reached the player");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What one player's connection received about grids.
#[derive(Default)]
struct Seen {
    records: Vec<(u64, Vec<u8>)>,
    removed: Vec<u64>,
    poses: Vec<protocol::GridPoseUpdate>,
}

fn drain(rx: &mut UnboundedReceiver<ToConn>, seen: &mut Seen) {
    use protocol::Message;
    while let Ok(msg) = rx.try_recv() {
        match msg {
            ToConn::Event(protocol::ServerEvent::Grid { id, record, .. }) => {
                seen.records.push((id, record));
            }
            ToConn::Event(protocol::ServerEvent::GridRemoved { id, .. }) => seen.removed.push(id),
            ToConn::Datagram(bytes) => {
                let d = protocol::EntityDatagram::decode(&bytes).expect("datagram");
                seen.poses.extend(d.grids);
            }
            _ => {}
        }
    }
}

#[test]
fn a_player_gets_grid_records_poses_and_removals() {
    let dir = temp("replicate");
    let reg = registry();
    let mut g = Game::new(world(&dir, 4, 3));
    g.player("alice", DVec3::new(8.5, 200.0, 8.5));
    let mut seen = Seen::default();
    let id =
        g.w.insert_grid(corner(DVec3::new(20.0, 200.0, 20.0)))
            .expect("insert");
    let far =
        g.w.insert_grid(corner(DVec3::new(3000.0, 200.0, 0.0)))
            .expect("insert");
    let deadline = Instant::now() + Duration::from_secs(60);
    // The grid falls once its terrain is there: its poses move.
    while !seen.poses.iter().any(|p| p.id == id.0 && p.pos[1] < -5.0) {
        assert!(Instant::now() < deadline, "no falling poses");
        g.tick();
        drain(&mut g._rx[0], &mut seen);
    }
    assert_eq!(seen.records.len(), 1, "sent once while unchanged");
    assert!(seen.poses.iter().all(|p| p.id != far.0), "far grid unseen");
    let record = Grid::decode(&seen.records[0].1, &reg, &[]).expect("record");
    assert_eq!(record.id(), id);
    assert_eq!(record.block_count(), 9);

    // A changed grid is sent again.
    g.w.set_grid_block(id, BlockPos::new(4, 0, 0), world::BlockStateId::AIR)
        .expect("break");
    g.tick();
    g.tick();
    drain(&mut g._rx[0], &mut seen);
    assert_eq!(seen.records.len(), 2);

    // A removed grid is dropped by the client.
    g.w.remove_grid(id);
    g.tick();
    drain(&mut g._rx[0], &mut seen);
    assert_eq!(seen.removed, vec![id.0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One tick with an intent from `id` holding `input`; returns the newest
/// correction the player got.
fn step_player(
    g: &mut Game,
    id: &str,
    tick: &mut u32,
    input: &sim::physics::PlayerInput,
    last: &mut Option<protocol::Correction>,
) {
    use protocol::Message;
    *tick += 1;
    // The hash never matches: every tick is answered with a correction.
    let intent = netcode::input::intent(*tick, input, 0.0, 0.0, 0);
    g._tx
        .send(ToWorld::Intents {
            id: id.to_owned(),
            intents: vec![intent],
            ack_snapshot: 0,
        })
        .expect("send");
    g.tick();
    while let Ok(msg) = g._rx[0].try_recv() {
        if let ToConn::Datagram(bytes) = msg {
            let d = protocol::EntityDatagram::decode(&bytes).expect("datagram");
            if let Some(c) = d.correction {
                *last = Some(c);
            }
        }
    }
}

#[test]
fn a_player_boards_a_deck_and_rides_it_up() {
    let dir = temp("ride");
    let reg = registry();
    let stone = reg.state_id("core:stone").expect("stone");
    let mut g = Game::new(world(&dir, 4, 3));
    g.player("alice", DVec3::new(8.5, 200.0, 8.5));
    g.until(60, "the columns around the player", |w| {
        w.block_at(BlockPos::new(0, 200, 0)).is_some()
    });
    // A flat floor in the air (a grid taken apart there), a 5×5 slab on it.
    let slab_of = |side: i32| {
        let mut slab = Grid::new(GridId(0));
        for x in 0..side {
            for z in 0..side {
                slab.set_block(BlockPos::new(x, 0, z), stone, &reg)
                    .expect("fits");
            }
        }
        slab
    };
    let mut floor = slab_of(11);
    floor.pose.position = DVec3::new(3.0, 180.0, 3.0);
    let floor = g.w.insert_grid(floor).expect("insert");
    g.w.disassemble_grid(floor).expect("disassemble");
    let mut slab = slab_of(5);
    slab.pose.position = DVec3::new(6.0, 181.0, 6.0);
    let id = g.w.insert_grid(slab).expect("insert");
    let mut tick = 0;
    let mut last = None;
    let still = sim::physics::PlayerInput::default();
    let deadline = Instant::now() + Duration::from_secs(90);
    while !g
        .w
        .grid_info(id)
        .is_some_and(|i| i.state == Some(GridState::Sleeping))
    {
        assert!(Instant::now() < deadline, "the slab never rested");
        step_player(&mut g, "alice", &mut tick, &still, &mut last);
    }
    // Put the player just above the deck.
    let rest = g.w.grid_info(id).expect("grid").pose.position;
    g.w.teleport_for_test("alice", rest + DVec3::new(2.5, 3.0, 2.5));
    for _ in 0..30 {
        step_player(&mut g, "alice", &mut tick, &still, &mut last);
    }
    let c = last.expect("corrections");
    assert_eq!(c.frame, id.0, "not aboard: {c:?}");
    assert!((c.pos[1] - 1.0).abs() < 1e-3, "on the deck: {c:?}");

    // Lift the slab well over its weight: the rider goes up with it.
    let mass =
        g.w.grid(id)
            .expect("grid")
            .mass()
            .props()
            .expect("mass")
            .mass;
    let start = g.w.player_pos("alice").expect("alice").y;
    for _ in 0..40 {
        let force = glam::Vec3::new(0.0, (mass * 40.0) as f32, 0.0);
        assert!(g.w.apply_grid_force(id, glam::Vec3::new(2.5, 0.5, 2.5), force));
        step_player(&mut g, "alice", &mut tick, &still, &mut last);
    }
    let up = g.w.player_pos("alice").expect("alice").y - start;
    let deck = g.w.grid_info(id).expect("grid").pose.position.y - rest.y;
    assert!(deck > 5.0, "the slab did not lift: {deck}");
    assert!((up - deck).abs() < 0.2, "rider {up}, deck {deck}");
    let c = last.expect("corrections");
    assert_eq!(c.frame, id.0);
    assert!((c.pos[1] - 1.0).abs() < 1e-3, "still on the deck: {c:?}");

    // Walking off the edge leaves the grid.
    let walk = sim::physics::PlayerInput {
        forward: 1.0,
        ..still
    };
    for _ in 0..30 {
        step_player(&mut g, "alice", &mut tick, &walk, &mut last);
    }
    assert_eq!(last.expect("corrections").frame, 0, "left the deck");
    let _ = std::fs::remove_dir_all(&dir);
}
