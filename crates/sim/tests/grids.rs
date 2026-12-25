//! Moving grids in a region's Rapier world (T4-03, ADR-0019): falling and
//! resting on terrain, lift, buoyancy, edits, the force API, the budget
//! freeze, handoff, and deterministic golden poses.
#![cfg(feature = "moving_grids")]

use glam::{DVec3, Quat, Vec3};
use sim::grids::{
    Grid, GridId, GridImpact, GridLimits, GridPose, GridState, GridWorld, GridWorldConfig,
    MapTerrain, ship_fixture,
};
use world::coords::BlockPos;
use world::dimension::DimensionPhysics;
use world::{BlockDef, BlockStateId, Registry, RegistryBuilder};

fn registry() -> Registry {
    let defs = [
        "id = \"t:stone\"\nopaque = true",
        "id = \"t:wood\"\nopaque = true\ntags = [\"physics:light\"]",
        "id = \"t:balloon\"\nopaque = true\ntags = [\"physics:light\"]\n[physics]\nlift = 3.0",
        "id = \"t:glass\"\nopaque = true\n[physics]\nfragile = true\nbreak_energy = 50.0",
        "id = \"t:water\"\ncollision = \"none\"\n[physics]\nfluid = true",
    ]
    .iter()
    .map(|s| BlockDef::from_toml(s).expect("valid block"))
    .collect();
    let mut b = RegistryBuilder::new();
    b.add_mod("t", defs);
    b.build().expect("valid registry")
}

fn id(reg: &Registry, name: &str) -> BlockStateId {
    reg.state_id(name).expect("registered")
}

/// A stone floor whose top is at y = 16 over x, z in -32..64.
fn floor(reg: &Registry) -> MapTerrain {
    let mut t = MapTerrain::default();
    let stone = id(reg, "t:stone");
    for x in -32..64 {
        for z in -32..64 {
            t.set(BlockPos::new(x, 15, z), stone);
        }
    }
    t
}

fn world(reg: &Registry, dimension: DimensionPhysics) -> GridWorld {
    GridWorld::new(
        GridWorldConfig {
            dimension,
            limits: GridLimits {
                physics_ms_per_tick: f64::INFINITY,
                ..GridLimits::default()
            },
            origin: DVec3::new(16.0, 32.0, 16.0),
        },
        reg,
    )
}

fn cube(reg: &Registry, gid: u64, state: &str, n: i32, at: DVec3) -> Grid {
    let s = id(reg, state);
    let mut g = Grid::new(GridId(gid));
    for x in 0..n {
        for y in 0..n {
            for z in 0..n {
                g.set_block(BlockPos::new(x, y, z), s, reg).expect("fits");
            }
        }
    }
    g.pose.position = at;
    g
}

#[test]
fn a_grid_falls_and_rests_on_terrain() {
    let reg = registry();
    let terrain = floor(&reg);
    let mut w = world(&reg, DimensionPhysics::default());
    w.insert(cube(&reg, 1, "t:stone", 3, DVec3::new(4.0, 30.0, 4.0)))
        .expect("insert");
    let mut built = 0;
    for _ in 0..200 {
        built += w.step(&terrain, &[]).terrain_built;
    }
    let g = w.grid(GridId(1)).expect("grid");
    assert!(
        (g.pose.position.y - 16.0).abs() < 0.05,
        "rests on the floor top: {:?}",
        g.pose.position
    );
    assert!(g.velocity.linear.length() < 0.05);
    assert!(built > 0 && w.terrain_cached() > 0);
    assert_eq!(w.state(GridId(1)), Some(GridState::Sleeping));
}

#[test]
fn lift_raises_a_balloon_grid_but_not_in_vacuum() {
    let reg = registry();
    let terrain = MapTerrain::default();
    for (pressure, rises) in [(1.0, true), (0.0, false)] {
        let mut w = world(
            &reg,
            DimensionPhysics {
                pressure,
                ..DimensionPhysics::default()
            },
        );
        // Balloons: mass 0.25, lift 3 each.
        w.insert(cube(&reg, 1, "t:balloon", 2, DVec3::new(0.0, 100.0, 0.0)))
            .expect("insert");
        for _ in 0..40 {
            w.step(&terrain, &[]);
        }
        let y = w.grid(GridId(1)).expect("grid").pose.position.y;
        assert_eq!(y > 100.5, rises, "pressure {pressure}: y = {y}");
        assert_eq!(y < 99.5, !rises, "pressure {pressure}: y = {y}");
    }
}

#[test]
fn a_gravity_source_pulls_a_grid_in_vacuum() {
    // T4-07: no uniform gravity, no air; a planet 100 blocks along +x.
    let reg = registry();
    let terrain = MapTerrain::default();
    let space = DimensionPhysics {
        gravity: [0.0; 3],
        pressure: 0.0,
        sources: vec![world::dimension::GravitySource {
            center: [100.0, 50.0, 0.0],
            radius: 50.0,
            surface_gravity: 9.8,
        }],
        ..DimensionPhysics::default()
    };
    let mut w = world(&reg, space);
    let g = cube(&reg, 1, "t:stone", 2, DVec3::new(-1.0, 49.0, -1.0));
    w.insert(g).expect("insert");
    for _ in 0..20 {
        w.step(&terrain, &[DVec3::ZERO]);
    }
    let v = w.grid(GridId(1)).expect("grid").velocity.linear;
    // 1 s at 9.8 × (50 / 100)² ≈ 2.45 m/s towards the source, nothing else.
    assert!((v.x - 2.45).abs() < 0.2, "{v:?}");
    assert!(v.y.abs() < 0.05 && v.z.abs() < 0.05, "{v:?}");
}

#[test]
fn light_wood_floats_in_water() {
    let reg = registry();
    let mut terrain = floor(&reg);
    let water = id(&reg, "t:water");
    for x in -16..32 {
        for z in -16..32 {
            for y in 16..24 {
                terrain.set(BlockPos::new(x, y, z), water);
            }
        }
    }
    let mut w = world(&reg, DimensionPhysics::default());
    // Wood: mass 0.25 per m³ in water of density 1 → floats ~¼ submerged.
    w.insert(cube(&reg, 1, "t:wood", 4, DVec3::new(2.0, 30.0, 2.0)))
        .expect("insert");
    for _ in 0..400 {
        w.step(&terrain, &[]);
    }
    let y = w.grid(GridId(1)).expect("grid").pose.position.y;
    assert!(
        (21.0..24.0).contains(&y),
        "floats at the surface (24), not on the bottom (16): y = {y}"
    );
}

#[test]
fn edits_rebuild_one_section_and_move_the_center_of_mass() {
    let reg = registry();
    let terrain = MapTerrain::default();
    let mut w = world(
        &reg,
        DimensionPhysics {
            gravity: [0.0; 3],
            ..DimensionPhysics::default()
        },
    );
    w.insert(ship_fixture(GridId(1), id(&reg, "t:stone"), &reg))
        .expect("insert");
    let before = w.center_of_mass(GridId(1)).expect("grid");
    let g = w.grid_mut(GridId(1)).expect("grid");
    for z in 0..8 {
        g.set_block(BlockPos::new(20, 0, z), BlockStateId::AIR, &reg)
            .expect("remove");
    }
    let report = w.step(&terrain, &[]);
    assert_eq!(report.section_rebuilds, 1);
    let after = w.center_of_mass(GridId(1)).expect("grid");
    assert!(after.x < before.x && after.y > before.y);
}

#[test]
fn forces_and_torques_from_the_api() {
    let reg = registry();
    let terrain = MapTerrain::default();
    let mut w = world(&reg, DimensionPhysics::default());
    w.insert(cube(&reg, 1, "t:stone", 2, DVec3::new(0.0, 100.0, 0.0)))
        .expect("insert");
    for _ in 0..20 {
        // Twice the weight (8 blocks × 9.8), up, at the center of mass.
        w.apply_force(
            GridId(1),
            Vec3::splat(1.0),
            Vec3::new(0.0, 2.0 * 8.0 * 9.8, 0.0),
        );
        w.apply_torque(GridId(1), Vec3::new(0.0, 5.0, 0.0));
        w.step(&terrain, &[]);
    }
    let g = w.grid(GridId(1)).expect("grid");
    assert!(g.pose.position.y > 100.5, "{:?}", g.pose.position);
    assert!(g.velocity.angular.y > 0.1, "{:?}", g.velocity);
}

#[test]
fn over_budget_freezes_the_farthest_grid_and_wakes_the_nearest() {
    let reg = registry();
    let terrain = MapTerrain::default();
    let mut w = world(&reg, DimensionPhysics::default());
    for (i, x) in [0.0, 100.0, 200.0].into_iter().enumerate() {
        w.insert(cube(
            &reg,
            i as u64 + 1,
            "t:stone",
            2,
            DVec3::new(x, 100.0, 0.0),
        ))
        .expect("insert");
    }
    let player = [DVec3::new(0.0, 100.0, 0.0)];
    w.set_limits(GridLimits {
        physics_ms_per_tick: 0.0,
        ..GridLimits::default()
    });
    assert_eq!(w.step(&terrain, &player).frozen, 1);
    assert_eq!(w.state(GridId(3)), Some(GridState::Frozen));
    w.step(&terrain, &player);
    assert_eq!(w.state(GridId(2)), Some(GridState::Frozen));
    assert_eq!(w.state(GridId(1)), Some(GridState::Active));
    let frozen_y = w.grid(GridId(3)).expect("grid").pose.position.y;
    w.step(&terrain, &player);
    assert_eq!(w.grid(GridId(3)).expect("grid").pose.position.y, frozen_y);
    assert_eq!(w.state(GridId(1)), Some(GridState::Frozen));

    w.set_limits(GridLimits {
        physics_ms_per_tick: f64::INFINITY,
        ..GridLimits::default()
    });
    assert_eq!(w.step(&terrain, &player).unfrozen, 1);
    assert_eq!(w.state(GridId(1)), Some(GridState::Active));
    assert_eq!(w.state(GridId(2)), Some(GridState::Frozen));
    w.step(&terrain, &player);
    assert_eq!(w.state(GridId(2)), Some(GridState::Active));
    assert_eq!(w.state(GridId(3)), Some(GridState::Frozen));
}

#[test]
fn limits_refuse_extra_grids_and_blocks() {
    let reg = registry();
    let mut w = world(&reg, DimensionPhysics::default());
    w.set_limits(GridLimits {
        max_grids: 1,
        max_blocks_per_grid: 10,
        physics_ms_per_tick: 2.0,
    });
    assert!(w.insert(cube(&reg, 1, "t:stone", 3, DVec3::ZERO)).is_err());
    w.insert(cube(&reg, 1, "t:stone", 2, DVec3::ZERO))
        .expect("8 blocks fit");
    assert!(w.insert(cube(&reg, 2, "t:stone", 1, DVec3::ZERO)).is_err());
    let g = w.grid_mut(GridId(1)).expect("grid");
    let stone = id(&reg, "t:stone");
    g.set_block(BlockPos::new(5, 0, 0), stone, &reg).expect("9");
    g.set_block(BlockPos::new(6, 0, 0), stone, &reg)
        .expect("10");
    assert!(g.set_block(BlockPos::new(7, 0, 0), stone, &reg).is_err());
}

#[test]
fn handoff_keeps_pose_and_velocity() {
    let reg = registry();
    let terrain = MapTerrain::default();
    let mut a = world(&reg, DimensionPhysics::default());
    a.insert(cube(&reg, 1, "t:stone", 2, DVec3::new(10.0, 200.0, 10.0)))
        .expect("insert");
    for _ in 0..10 {
        a.step(&terrain, &[]);
    }
    let grid = a.remove(GridId(1)).expect("removed");
    assert!(a.is_empty());
    let (pose, vel) = (grid.pose, grid.velocity);
    assert!(vel.linear.y < -4.0);
    let mut bytes = Vec::new();
    grid.encode(&mut bytes);
    let mut b = GridWorld::new(
        GridWorldConfig {
            dimension: DimensionPhysics::default(),
            limits: GridLimits::default(),
            origin: DVec3::new(500.0, 0.0, 500.0),
        },
        &reg,
    );
    b.insert(Grid::decode(&bytes, &reg, &[]).expect("decodes"))
        .expect("insert");
    let g = b.grid(GridId(1)).expect("grid");
    assert!((g.pose.position - pose.position).length() < 1e-3);
    assert_eq!(g.velocity, vel);
    let swept = b.swept_bounds(GridId(1), 1.0).expect("grid");
    assert!(swept.0.y < pose.position.y - 1.0 + vel.linear.y as f64 * 0.05 + 1e-6);
}

/// The golden scenario: a tilted ship falls on the floor, a balloon cube rises
/// and a pushed cube spins.
fn golden_run(reg: &Registry) -> Vec<GridPose> {
    let terrain = floor(reg);
    let mut w = world(reg, DimensionPhysics::default());
    let mut ship = ship_fixture(GridId(1), id(reg, "t:stone"), reg);
    ship.pose = GridPose {
        position: DVec3::new(-4.0, 24.0, 8.0),
        // About z by 0.2 rad, about x by 0.1 rad, from `libm` so that every
        // platform starts the golden scenario from the same bits (T1-68).
        rotation: Quat::from_xyzw(0.0, 0.0, libm::sinf(0.1), libm::cosf(0.1))
            * Quat::from_xyzw(libm::sinf(0.05), 0.0, 0.0, libm::cosf(0.05)),
    };
    w.insert(ship).expect("ship");
    w.insert(cube(reg, 2, "t:balloon", 2, DVec3::new(30.0, 20.0, 30.0)))
        .expect("balloon");
    w.insert(cube(reg, 3, "t:stone", 2, DVec3::new(-20.0, 40.0, -20.0)))
        .expect("cube");
    for _ in 0..120 {
        w.apply_force(
            GridId(3),
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(20.0, 0.0, 0.0),
        );
        w.step(&terrain, &[]);
    }
    w.ids().map(|i| w.grid(i).expect("grid").pose).collect()
}

#[test]
fn golden_poses_are_deterministic() {
    let reg = registry();
    let a = golden_run(&reg);
    let b = golden_run(&reg);
    assert_eq!(a, b, "two runs must be bit-identical");
    for p in &a {
        println!(
            "GOLDEN {:?} {:?}",
            p.position.to_array(),
            p.rotation.to_array()
        );
    }
    // Recorded on the first run (x86_64 Linux, Rapier 0.36.1 with
    // enhanced-determinism); a change means the physics changed.
    let golden: [([f64; 3], [f32; 4]); 3] = GOLDEN;
    for (p, (pos, rot)) in a.iter().zip(golden) {
        assert!(
            (p.position - DVec3::from_array(pos)).length() < 1e-4,
            "{:?} vs {pos:?}",
            p.position
        );
        let q = Quat::from_array(rot);
        assert!(
            p.rotation.dot(q).abs() > 1.0 - 1e-6,
            "{:?} vs {q:?}",
            p.rotation
        );
    }
}

const GOLDEN: [([f64; 3], [f32; 4]); 3] = [
    (
        [-2.950366973876953, 15.999996185302734, 6.575094223022461],
        [6.1610564e-8, -0.044341065, -1.0921863e-7, 0.9990165],
    ),
    ([30.0, 37.209853649139404, 30.0], [0.0, 0.0, 0.0, 1.0]),
    (
        [-16.214317321777344, 17.999969482421875, -16.847705841064453],
        [-0.015089844, -0.7069446, 0.7069465, -0.015115295],
    ),
];

/// A terrain whose columns at x ≥ 0 are not loaded yet.
struct HalfLoaded(MapTerrain, std::cell::Cell<bool>);

impl sim::grids::TerrainSource for HalfLoaded {
    fn section(&self, pos: world::coords::SectionPos) -> Option<(&world::Section, u64)> {
        sim::grids::TerrainSource::section(&self.0, pos)
    }

    fn column_loaded(&self, x: i32, _z: i32) -> bool {
        x < 0 || self.1.get()
    }
}

#[test]
fn a_grid_waits_for_its_terrain_to_load() {
    let reg = registry();
    let terrain = HalfLoaded(floor(&reg), std::cell::Cell::new(false));
    let mut w = world(&reg, DimensionPhysics::default());
    w.insert(cube(&reg, 1, "t:stone", 2, DVec3::new(4.0, 30.0, 4.0)))
        .expect("insert");
    for _ in 0..20 {
        w.step(&terrain, &[]);
    }
    let g = w.grid(GridId(1)).expect("grid");
    assert_eq!(w.state(GridId(1)), Some(GridState::Waiting));
    assert_eq!(g.pose.position.y, 30.0, "held in place");
    terrain.1.set(true);
    for _ in 0..200 {
        w.step(&terrain, &[]);
    }
    let g = w.grid(GridId(1)).expect("grid");
    assert!(
        (g.pose.position.y - 16.0).abs() < 0.05,
        "{:?}",
        g.pose.position
    );
}

/// Steps until the grid has lain still a while; every impact reported.
fn impacts_of_a_drop(reg: &Registry, state: &str, height: f64) -> Vec<GridImpact> {
    let terrain = floor(reg);
    let mut w = world(reg, DimensionPhysics::default());
    w.insert(cube(reg, 1, state, 3, DVec3::new(4.0, 16.0 + height, 4.0)))
        .expect("insert");
    let mut impacts = Vec::new();
    for _ in 0..200 {
        w.step(&terrain, &[]);
        w.take_impacts(&mut impacts);
    }
    impacts
}

#[test]
fn a_hard_landing_breaks_fragile_blocks_and_nothing_else() {
    let reg = registry();
    let hit = impacts_of_a_drop(&reg, "t:glass", 12.0);
    assert!(!hit.is_empty(), "a 12-block fall breaks glass");
    // Only blocks of the face that hit, and above the limit.
    for i in &hit {
        assert_eq!(i.grid, GridId(1));
        assert_eq!(i.block.y, 0, "{i:?}");
        assert!(i.energy > 50.0, "{i:?}");
    }
    assert!(
        impacts_of_a_drop(&reg, "t:glass", 0.05).is_empty(),
        "resting"
    );
    assert!(impacts_of_a_drop(&reg, "t:stone", 12.0).is_empty(), "stone");
}
