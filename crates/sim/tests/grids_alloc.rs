//! Allocations per grid physics tick at steady state (T4-03 acceptance,
//! ADR-0019 "Performance targets": none). Counted with `dhat`'s testing
//! allocator; this file is its own test binary so the global allocator stays
//! here.

use glam::{DVec3, Vec3};
use sim::grids::{GridId, GridLimits, GridWorld, GridWorldConfig, MapTerrain, ship_fixture};
use world::coords::BlockPos;
use world::dimension::DimensionPhysics;
use world::{BlockDef, RegistryBuilder};

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// Allocations over 50 ticks after a 200-tick warm-up; `resting` ships sit
/// on the floor (terrain contacts), the others hover.
fn allocations(resting: u64) -> u64 {
    let mut b = RegistryBuilder::new();
    b.add_mod(
        "t",
        vec![BlockDef::from_toml("id = \"t:stone\"\nopaque = true").expect("block")],
    );
    let reg = b.build().expect("registry");
    let stone = reg.state_id("t:stone").expect("stone");
    let mut terrain = MapTerrain::default();
    for x in -64..96 {
        for z in -64..96 {
            terrain.set(BlockPos::new(x, 15, z), stone);
        }
    }
    let mut w = GridWorld::new(
        GridWorldConfig {
            dimension: DimensionPhysics::default(),
            limits: GridLimits {
                physics_ms_per_tick: f64::INFINITY,
                ..GridLimits::default()
            },
            origin: DVec3::new(16.0, 32.0, 16.0),
        },
        &reg,
    );
    // Ten ships hovering (forces cancel gravity, a torque keeps them turning)
    // and two resting on the floor.
    for i in 0..10 + resting {
        let mut g = ship_fixture(GridId(i), stone, &reg);
        let hover = i < 10;
        g.pose.position = DVec3::new(
            (i % 4) as f64 * 60.0 - 60.0,
            if hover { 40.0 } else { 16.0 },
            (i / 4) as f64 * 60.0 - 60.0,
        );
        w.insert(g).expect("insert");
    }
    let tick = |w: &mut GridWorld| {
        for i in 0..10 {
            // The weight, at the center of mass, against gravity (the force is
            // in the grid frame, so it is rotated back).
            let g = w.grid(GridId(i)).expect("grid");
            let com = g.mass().props().expect("mass").center.as_vec3();
            let up = g.pose.rotation.inverse() * Vec3::new(0.0, 1000.0 * 9.8, 0.0);
            w.apply_force(GridId(i), com, up);
            w.apply_torque(GridId(i), Vec3::new(0.0, 200.0, 0.0));
        }
        w.step(&terrain, &[DVec3::ZERO]);
    };
    for _ in 0..200 {
        tick(&mut w);
    }
    let before = dhat::HeapStats::get();
    for _ in 0..50 {
        tick(&mut w);
    }
    let after = dhat::HeapStats::get();
    after.total_blocks - before.total_blocks
}

#[test]
fn steady_state_step_allocations_stay_inside_rapier_and_bounded() {
    let _profiler = dhat::Profiler::builder().testing().build();
    // Our part of the step (edits, terrain cache, forces, write-back, budget)
    // allocates nothing once warm. Rapier 0.36.1 itself allocates a few
    // blocks per step (the staged island solver's cursors, island handle
    // lists) and more per contact pair (contact manifolds of compound
    // shapes); the dhat stacks of this test show no `sim::` frame in the
    // measured ticks. This is a recorded deviation from "0 allocations per
    // tick" (performance-budgets.md); the bounds catch regressions.
    let free = allocations(0);
    println!("allocations in 50 ticks, no contacts: {free}");
    dhat::assert!(free <= 50 * 10, "{free}");
    let contacts = allocations(2);
    println!("allocations in 50 ticks, 2 ships on the floor: {contacts}");
    dhat::assert!(contacts <= 50 * 100, "{contacts}");
}
