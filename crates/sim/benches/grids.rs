//! T4-03 benchmarks (ADR-0019 targets): one region's grid physics tick with
//! 50 grids of 1,000 blocks (≤ 2 ms), and one section collider rebuild after
//! an edit (≤ 50 µs).
//!
//! - `grids_step_50x1000_hover`: ships in the air, held up by the force API
//!   and turning (every body awake, no contacts);
//! - `grids_step_50x1000_sliding`: ships on the floor pushed sideways (awake,
//!   with terrain contacts) — the worst case of the three;
//! - `grids_step_50x1000_resting`: ships at rest on the floor (asleep);
//! - `grids_section_rebuild`: one block toggled in a ship section, then the
//!   collider and mass update of that section.

use std::time::Instant;

use criterion::{Criterion, criterion_group, criterion_main};
use glam::{DVec3, Vec3};
use sim::grids::{GridId, GridLimits, GridWorld, GridWorldConfig, MapTerrain, ship_fixture};
use world::coords::BlockPos;
use world::dimension::DimensionPhysics;
use world::{BlockDef, BlockStateId, Registry, RegistryBuilder};

const GRIDS: u64 = 50;

fn registry() -> Registry {
    let mut b = RegistryBuilder::new();
    b.add_mod(
        "t",
        vec![BlockDef::from_toml("id = \"t:stone\"\nopaque = true").expect("block")],
    );
    b.build().expect("registry")
}

/// 50 ships in a 10 × 5 lattice over a stone floor (top at y = 16).
fn setup(reg: &Registry, y: f64) -> (GridWorld, MapTerrain) {
    let stone = reg.state_id("t:stone").expect("stone");
    let mut terrain = MapTerrain::default();
    for x in -16..320 {
        for z in -16..112 {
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
            origin: DVec3::new(150.0, 32.0, 48.0),
        },
        reg,
    );
    for i in 0..GRIDS {
        let mut g = ship_fixture(GridId(i), stone, reg);
        g.pose.position = DVec3::new((i % 10) as f64 * 30.0, y, (i / 10) as f64 * 20.0);
        w.insert(g).expect("insert");
    }
    (w, terrain)
}

fn bench_step(
    c: &mut Criterion,
    name: &str,
    y: f64,
    warmup: usize,
    push: impl Fn(&mut GridWorld, u64),
) {
    let reg = registry();
    let (mut w, terrain) = setup(&reg, y);
    let mut t = 0u64;
    for _ in 0..warmup {
        push(&mut w, t);
        w.step(&terrain, &[DVec3::ZERO]);
        t += 1;
    }
    c.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let start = Instant::now();
            for _ in 0..iters {
                push(&mut w, t);
                w.step(&terrain, &[DVec3::ZERO]);
                t += 1;
            }
            start.elapsed()
        });
    });
}

fn step(c: &mut Criterion) {
    let weight = 1000.0 * 9.8;
    bench_step(c, "grids_step_50x1000_hover", 60.0, 20, |w, t| {
        for i in 0..GRIDS {
            w.apply_force(
                GridId(i),
                Vec3::new(12.0, 5.0, 4.0),
                Vec3::new(0.0, weight, 0.0),
            );
            let s = if (t / 40 + i) % 2 == 0 { 1.0 } else { -1.0 };
            w.apply_torque(GridId(i), Vec3::new(0.0, 300.0 * s, 0.0));
        }
    });
    bench_step(c, "grids_step_50x1000_sliding", 16.0, 20, |w, t| {
        let s = if (t / 40) % 2 == 0 { 1.0 } else { -1.0 };
        for i in 0..GRIDS {
            w.apply_force(
                GridId(i),
                Vec3::new(12.0, 5.0, 4.0),
                Vec3::new(9000.0 * s, 0.0, 0.0),
            );
        }
    });
    bench_step(c, "grids_step_50x1000_resting", 16.0, 200, |_, _| {});
}

fn rebuild(c: &mut Criterion) {
    let reg = registry();
    let stone = reg.state_id("t:stone").expect("stone");
    let (mut w, terrain) = setup(&reg, 60.0);
    w.step(&terrain, &[]);
    let mut on = false;
    c.bench_function("grids_section_rebuild", |b| {
        b.iter(|| {
            on = !on;
            let state = if on { BlockStateId::AIR } else { stone };
            w.grid_mut(GridId(0))
                .expect("grid")
                .set_block(BlockPos::new(6, 0, 3), state, &reg)
                .expect("edit");
            assert_eq!(w.sync_edits(), 1);
        });
    });
}

criterion_group!(benches, step, rebuild);
criterion_main!(benches);
