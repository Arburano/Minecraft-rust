# T1-35. Light edits ≤ 100 µs p95

- **Status:** done (2026-12-04, cloud autopilot)
- **Depends on:** T1-34
- **Owner:** agent (cloud)

## Goal

The torch edit through the persistent light window (T1-34, ADR-0020) cost 108–168 µs p50 on the VM, above the T1-16 target of ≤ 100 µs p95. Most of it was the repack of every touched section into `Nibbles`. Make window edits ≤ 100 µs p95, measured with the `light` bench `world_light`, both modes.

## Deliverables

- `LightWindow` records, per section, the local indices of the cells its BFS changed (the decrease and increase queues). `export` writes only those cells into the stored `SectionLight` in place (`WorldLight::section_mut`, which counts as a store: change log and column version), then compacts. A section with 2,048 or more changed cells, or not stored yet, is still packed whole.
- `LightWindow::export_full` (test only) is the old full repack, the reference.
- Test `window::tests::cell_export_equals_full_repack`: torches, stone and a shaft opened and roofed, stored light equal after every step, `Single`/`Packed` form included. Mutation check: skipping the sky writes makes it fail. `window_edits_equal_fresh_lighting_and_the_snapshot_path` stays green.
- Docs: `lighting.md`, `performance-budgets.md`, the report.

## Measured (cloud VM, 4 vCPU, release; VM numbers)

`light` bench `world_light`, seed 7, window mode, 1 run before and 2 after:

| Edit | Before p50 / p95 | After p50 / p95 |
| --- | --- | --- |
| torch place | 99 / 165 µs | 43–49 / 71–83 µs |
| torch restore | 89 / 147 µs | 43–46 / 71 µs |
| stone on the surface, place | 14 / 50 µs | 2 / 3–4 µs |
| roof over a 60-block shaft, place | 137 / 205 µs | 62–71 / 112–134 µs |
| roof over a 60-block shaft, remove | 85 / 128 µs | 26–29 / 50 µs |

## Report

[task-reports/t1-35-light-edits-under-100-us.md](../../task-reports/t1-35-light-edits-under-100-us.md)
