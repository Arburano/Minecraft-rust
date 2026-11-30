# T4-03: moving grids, storage and physics (part 1)

## What was done

This is the cloud part of T4-03: grids as data plus their rigid-body physics in one region (ADR-0019, `moving-structures.md`). Running grids in the server's region tick is part 2 (see "Issues encountered").

**`world`**

- New `world::physics`:
  - `BlockPhysics` holds mass, inertia multipliers, volume, friction, restitution, fragile, break energy, lift, structural and fluid.
  - Defaults come from the collision shape. A full or model shape is a unit cube of mass 1; a block without collision has no mass.
  - Then the `physics:*` tags are applied (`light`, `heavy`, `slippery`, `bouncy`, `structural`), then the optional `[physics]` table.
  - Out-of-range values, unknown `physics:*` tags and a fluid that has collision are errors.
- Block files accept `tags = [...]` and `[physics]`. `BlockDef` has two new fields, `tags` and `physics`. `Registry::physics(id)` reads the data back.
- `core:water` is marked `fluid = true`.

**`sim::grids`** (new module; the storage parts always compile, the physics needs the `moving_grids` feature)

- `Grid`:
  - sparse 16³ sections in local block coordinates, with a version per section;
  - a pose (`f64` position of the local origin, plus a quaternion) and a velocity;
  - a block limit and a list of dirty sections;
  - a record format (`GRD1`: id, pose, velocity, T1-02 sections) with `decode` and id remapping, used by the grid store and for handoff.
- `MassAccum`:
  - incremental sums: mass, first and second moments, the blocks' own inertia, volume, lift and the lift moment;
  - `props()` gives the center of mass and the inertia tensor through the parallel-axis theorem;
  - `reference()` re-sums every block, as the reference implementation (rule 4).
- `boxes`: a greedy 3D box merge of a 16³ solid mask using bit rows, a one-box-per-cell reference, and a rasterizer for the tests.
- `GridLimits` reads `data/grids/limits.toml`, merged over the mods (`mods/core/data/grids/limits.toml` has the defaults: 256 grids, 32,768 blocks, 2 ms).
- `GridWorld` (Rapier 0.36.1, `enhanced-determinism`) runs one physics world per region at 20 Hz with 3 solver substeps:
  - grid bodies get their mass from `MassAccum`, and their colliders have density 0;
  - each grid section is one compound of merged boxes, rebuilt only when that section is edited;
  - terrain sections that a grid's swept bounds touch become static colliders, cached by section version and dropped after 40 ticks without a grid nearby;
  - forces: gravity from the dimension, quadratic drag scaled by pressure, buoyancy in fluid blocks (computed only near terrain that holds fluid), lift blocks scaled by the pressure at their height, and the native `apply_force` / `apply_torque` queued per tick in the grid frame;
  - CCD is on above 20 m/s;
  - Rapier's sleeping is used;
  - over the time budget, the awake grid farthest from any player is frozen each tick as a fixed, still walkable body; frozen grids wake nearest-first while a step takes under half the budget;
  - `insert` / `remove` move grids between regions, and `swept_bounds` / `center_of_mass` support ownership and the partition;
  - Rapier works in `f32` around the region origin, and poses stay in `f64`.
- `rapier3d` was added to `[workspace.dependencies]`. It is an optional dependency of `sim` (feature `moving_grids`), and the server's `moving_grids` feature now enables `sim/moving_grids`. `dhat` was added as a dev-dependency to count allocations without our own `unsafe` allocator.

**Tests** (cloud VM, 4 vCPU Intel Xeon 2.1 GHz, KVM, Rust 1.97.1)

- `world`: 3 tests for physics resolution and 1 registry test for tags and `[physics]`. All 51 `world` lib tests pass.
- `sim` lib, 11 grid tests:
  - box merge vs the reference on 120 random masks with fill from 1% to 100%: exact cover, no overlaps;
  - incremental mass vs the reference after 3,000 random edits;
  - parallel-axis cases;
  - limits merge, and that the core file parses;
  - set_block counts, dirty sections and limits;
  - the record round trip;
  - the 1,000-block ship fixture.
- `sim/tests/grids.rs`, 9 tests:
  - a falling grid comes to rest on the floor (y within 0.05 of the floor top) and goes to sleep;
  - a balloon grid rises at pressure 1 and falls in vacuum;
  - light wood floats in water between y 21 and 24 over a floor at 16;
  - an edit rebuilds exactly one section and moves the center of mass;
  - the force and torque API;
  - freezing over budget (farthest first) and waking (nearest first);
  - grid and block limits;
  - handoff through a record into a world with another origin;
  - **golden poses**: 120 ticks of a tilted ship landing, a balloon and a pushed cube. Two runs are bit-identical, and debug and release builds give the same golden values.
- `sim/tests/grids_alloc.rs` (dhat): see the allocation deviation below.

**Benchmarks** (`cargo bench -p sim --features moving_grids --bench grids`, same VM, criterion 100 samples, 1 run; VM numbers)

| Bench | Time | Target |
| --- | --- | --- |
| `grids_step_50x1000_hover` (50 ships of 1,000 blocks, awake, turning, no contacts) | 0.25 ms | ≤ 2 ms |
| `grids_step_50x1000_sliding` (pushed along the floor, with terrain contacts) | 0.43 ms | ≤ 2 ms |
| `grids_step_50x1000_resting` (asleep on the floor) | 0.023 ms | — |
| `grids_section_rebuild` (one edit: box merge + compound + mass) | 23 µs | ≤ 50 µs |

## What went wrong

- The first test expectations had two mistakes of mine, both in the tests:
  - a section z coordinate was wrong;
  - an inertia tolerance was too tight for `f32` block data (1/6 stored as `f32`).
- The first angular drag used the section bounds (16³ granularity) as the lever arm. Its cube made a small grid barely turn: 0.07 rad/s instead of about 1 under the test torque. I switched to the radius of gyration from the inertia tensor.
- The first freeze test missed that a third over-budget tick freezes the last awake grid too, so waking began with the nearest one. The test now checks that order.
- My first allocation test pushed the hovering ships off their center of mass. They tumbled into each other and the count was dominated by contacts and CCD. The test now applies the force at the center of mass. The allocation attribution came from the dhat stacks.

## Issues encountered

- **Allocation deviation:** the target is no allocations per tick at steady state. Our part of the step (edits, terrain cache, forces, write-back, budget) allocates nothing; the dhat stacks show no `sim::` frame in the measured ticks. Rapier 0.36.1 itself allocates each step: about 5 blocks per step without contacts (the staged island solver's cursors and island handle lists) and about 16 per step with two ships resting on terrain (contact manifolds of compound shapes). The test bounds both counts, at ≤ 10 and ≤ 100 per tick, and performance-budgets records the deviation. Follow-up: an upstream fix, or a pooled narrow phase.
- **Pose frame:** `moving-structures.md` said the stored pose is that of the center of mass. I store the pose of the local origin, with the center of mass as a local point, the way Rapier stores bodies. This way the pose does not jump when an edit moves the center of mass. The document is updated; ADR-0019 does not fix this detail.
- **Not done in part 1** (T4-03 stays `in-progress`):
  - running `GridWorld` inside the server's region tick when the build requires `moving_grids` (the `capabilities` test still says it has no subsystem);
  - the grid store next to the column store (the record format exists);
  - handoff in the T2-06 Exchange phase, and swept bounds as occupied area in the partition;
  - a laptop benchmark run.
- **For T4-04 and later:** impact events and `fragile` blocks; comparing a Rapier voxel shape (`SharedShape::voxels` exists in parry 0.31) with the box merge; `Collision::Model` counts as a full cube until block models have collision boxes.
- **MSRV:** `rapier3d` 0.36 declares Rust 1.86, and its `nalgebra` 0.35 declares 1.89, while the workspace says 1.85. The pinned toolchain is 1.97, so nothing breaks; I left the workspace `rust-version` as it is.
- **New dependencies:** `rapier3d` (heavy, accepted in ADR-0019, optional behind the feature) and `dhat` (dev-only, small).
