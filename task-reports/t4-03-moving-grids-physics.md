# T4-03: moving grids, storage and physics

## What was done

T4-03 came in two parts (ADR-0019, `moving-structures.md`). Part 1 (PR #47) holds the grids as data plus their rigid-body physics in one region. Part 2 runs them on the server, described at the end of this section.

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

**Part 2: grids on the server** (2026-11-30)

- **`world`:** `WorldMap::section(pos)` and `WorldMap::section_version(pos)`.
  - The version changes on every block change and every (re)insert of a column.
  - It is never reused: each map counts within its own range (`map id << 40`), so an edit does no atomic operation.
  - The version sits next to the section's dirty flags, so an edit touches one cache line.
- **`sim::grids`:**
  - `TerrainSource` is implemented for `WorldMap`, and has a new `column_loaded` method.
  - A new **Waiting** state: a grid whose swept bounds touch a column that is not loaded is held as a fixed body until the terrain arrives.
  - `GridWorld::can_insert` lets a caller keep a grid that would be refused.
  - `GridError::TooManyGrids` is a new error variant.
  - `Grid::with_id` re-keys a grid before it is inserted anywhere.
- **`server::grids`** (new, feature `moving_grids`):
  - `GridSetup` and `GridInfo`;
  - the node's dormant grids and owners;
  - the grid store `<world>/grids/<dimension>.grids` (format in `world-storage.md`, written atomically, remapped through the id table on load);
  - the occupied-area helper.
- **`server::region`:** each region keeps an optional `GridWorld`, created with its first grid. It steps it in its tick right after players move, against its own map; spawned players choose which grid freezes over budget. `RegionOutput::grid_ms` records the step time.
- **`server::game::World`:**
  - `enable_grids` loads the store.
  - `relocate_grids` runs after the partition, next to `relocate_walkers`. Each grid goes to the region covering its center-of-mass column; a handoff keeps its pose and velocity. A grid outside every territory, or arriving at a region already at `max_grids`, becomes dormant, and dormant grids wake when a territory covers them.
  - `grid_members` makes a grid within the view distance of a player of its region a partition member: swept bounds plus 2 columns.
  - Regions that hold grids are kept until those grids move out.
  - The grid store is saved at autosave and shutdown.
  - API: `insert_grid`, `grid_ids`, `grid_info`, `apply_grid_force`, `apply_grid_torque`, `grid_ms`, `autosave_now`.
- **`server` start:** a build requiring `moving_grids` now starts. A marker subsystem is registered, and every dimension gets grids with its own `DimensionPhysics`, using limits from `GridLimits::from_mods`.
- **Tests:**
  - `server/tests/grids.rs`, 3 tests on the generated classic world (seed 7):
    - a grid next to a player is `Waiting` on the first tick, then comes to rest asleep on the terrain (y = 64.00);
    - a grid 2,000 blocks away stays dormant and does not move; it wakes and falls when the player flies there, and goes dormant again when the player leaves; after `autosave_now` a new `World` on the same folder has it back with the same pose, and fresh ids continue after the saved ones;
    - two players 12 columns apart are in two regions, and a 24-block ship near one of them merges the two regions.
  - `sim/tests/grids.rs`: a new test for waiting while terrain is not loaded. The golden poses are unchanged.
  - `server` lib: a grid store round trip with id remapping and a bad file, plus the occupied-area rule.
  - `world/tests/world_map.rs`: section versions.
  - `server/tests/capabilities.rs`: a `moving_grids` build now starts with the feature, and is a clear error without it.
- **Before/after:** `world` bench `map_set_4096` on the VM, 2 before/after pairs: 134 → 143 µs and 147 → 157 µs per 4,096 edits. That is about +6%, roughly 2 ns per changed block. `get_block` does not change. Recorded in performance-budgets.

## What went wrong

- The first test expectations had two mistakes of mine, both in the tests:
  - a section z coordinate was wrong;
  - an inertia tolerance was too tight for `f32` block data (1/6 stored as `f32`).
- The first angular drag used the section bounds (16³ granularity) as the lever arm. Its cube made a small grid barely turn: 0.07 rad/s instead of about 1 under the test torque. I switched to the radius of gyration from the inertia tensor.
- The first freeze test missed that a third over-budget tick freezes the last awake grid too, so waking began with the nearest one. The test now checks that order.
- My first allocation test pushed the hovering ships off their center of mass. They tumbled into each other and the count was dominated by contacts and CCD. The test now applies the force at the center of mass. The allocation attribution came from the dhat stacks.

- (Part 2) The first section-version scheme used a process-wide atomic counter in `set_block`. It measured +11% on `map_set_4096` (one VM run). I switched to a per-map counter with a unique map id in the high bits, stored next to the dirty flags: about +6% over two before/after pairs.

## Issues encountered

- **Allocation deviation:** the target is no allocations per tick at steady state. Our part of the step (edits, terrain cache, forces, write-back, budget) allocates nothing; the dhat stacks show no `sim::` frame in the measured ticks. Rapier 0.36.1 itself allocates each step: about 5 blocks per step without contacts (the staged island solver's cursors and island handle lists) and about 16 per step with two ships resting on terrain (contact manifolds of compound shapes). The test bounds both counts, at ≤ 10 and ≤ 100 per tick, and performance-budgets records the deviation. Follow-up: an upstream fix, or a pooled narrow phase.
- **Pose frame:** `moving-structures.md` said the stored pose is that of the center of mass. I store the pose of the local origin, with the center of mass as a local point, the way Rapier stores bodies. This way the pose does not jump when an edit moves the center of mass. The document is updated; ADR-0019 does not fix this detail.
- **Part 2 deviations and follow-ups:**
  - **Handoff timing:** the handoff happens between ticks, in the restructure step together with test entities, not in the Exchange phase as `moving-structures.md` first said. Both are between region ticks; the document now says where it happens.
  - **Grids never claim territory on their own:** a grid counts in the partition only while a player of its region is within the view distance, so an unattended or runaway grid never keeps terrain loaded. This is my reading of ADR-0019's "swept bounds count as occupied"; the owner may want a different rule for long flights.
  - **Not yet:** assembly (T4-04), riding and replication to clients (T4-05), rendering (T4-06). Clients do not see grids yet.
  - **Laptop:** the benchmark confirmation on the laptop is still open.
- **For T4-04 and later:** impact events and `fragile` blocks; comparing a Rapier voxel shape (`SharedShape::voxels` exists in parry 0.31) with the box merge; `Collision::Model` counts as a full cube until block models have collision boxes.
- **MSRV:** `rapier3d` 0.36 declares Rust 1.86, and its `nalgebra` 0.35 declares 1.89, while the workspace says 1.85. The pinned toolchain is 1.97, so nothing breaks; I left the workspace `rust-version` as it is.
- **New dependencies:** `rapier3d` (heavy, accepted in ADR-0019, optional behind the feature) and `dhat` (dev-only, small).
