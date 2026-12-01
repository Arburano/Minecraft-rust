# T4-03. Moving grids: storage and physics

- **Status:** done (part 1: PR #47; part 2: server wiring). Follow-ups: laptop confirmation of the benchmarks; Rapier's per-step allocations (deviation)
- **Depends on:** T4-01, T4-02
- **Owner:** agent (cloud)

## Goal

[ADR-0019](../../docs/adr/0019-moving-block-structures.md), [moving-structures.md](../../docs/architecture/moving-structures.md): grids with their own sections and pose, simulated by Rapier in the region tick.

## Deliverables

- `Grid` (sections, pose `f64` + quaternion, velocity, mass properties) and the region grid index; `rapier3d` in `[workspace.dependencies]` behind the `moving_grids` feature.
- Block `[physics]` data and tags; mass, center of mass and inertia summed incrementally, with a reference implementation.
- Colliders: per-section box merge, rebuilt per edited section; terrain colliders near grids cached by section version.
- Forces: gravity, drag, buoyancy, `lift` blocks; a native force API for tests (the WIT API comes with T4-04).
- Sleeping, per-region limits (`data/grids/limits.toml`), freezing over budget; saving in a grid store.
- Region ownership and handoff; swept bounds count in the partition.

## Acceptance criteria

- [x] Benchmarks: 50 grids × 1,000 blocks ≤ 2 ms physics per region tick (cloud VM: 0.25 ms awake, 0.43 ms sliding on terrain); one section collider rebuild ≤ 50 µs (23 µs); no allocations per tick at steady state — **deviation**: our code allocates nothing, Rapier 0.36.1 allocates ≈ 5–16 blocks per step (`grids_alloc` test, performance-budgets). Laptop confirmation pending.
- [x] Deterministic golden poses after N ticks (`sim/tests/grids.rs`, 120 ticks, two runs bit-identical, debug and release equal).

## Progress

- **Part 1 (cloud, 2026-11-29):** block `[physics]` data and `physics:*` tags (`world::physics`, `Registry::physics`); `sim::grids`: `Grid` (sections, pose, velocity, incremental mass properties with a reference sum, record encode/decode), greedy box merge with a reference, `GridLimits` from `data/grids/limits.toml`, and `GridWorld` (feature `moving_grids`): one Rapier world per region, per-section compound colliders rebuilt on edit, terrain colliders cached by section version, gravity / drag / buoyancy / lift / native force API, sleeping, freezing over budget, insert/remove for handoff, swept bounds and center of mass for ownership. Report: [t4-03-moving-grids-physics](../../task-reports/t4-03-moving-grids-physics.md).
- **Part 2 (cloud, 2026-11-30):** `server::grids`: the region tick steps its `GridWorld` against its live columns (terrain cache keyed by the new `WorldMap::section_version`); grids follow the territories between ticks (handoff with pose and velocity, dormant outside every territory or over `max_grids`); grids near a player of their region occupy their swept bounds + 2 columns in the partition; grids wait (held) until the terrain they touch is loaded; the grid store `<world>/grids/<dimension>.grids` (autosave, shutdown, id-table remap); the `moving_grids` capability starts in every dimension with its own physics; native API on `World`. Tests: `server/tests/grids.rs` (rest on generated terrain, dormant ↔ woken ↔ dormant, restart from the store, region merge through a grid). The laptop benchmark run stays a follow-up.
