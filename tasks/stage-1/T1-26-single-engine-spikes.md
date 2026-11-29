# T1-26. Single engine spikes left after T1-25

- **Status:** in-progress (cloud part done 2026-11-29: counters, the unload fix; owner: laptop re-run)
- **Depends on:** T1-25
- **Owner:** agent (cloud) for the investigation and fixes; owner's laptop for the re-run

## Goal

The full T1-25 laptop run ([full run](../../docs/research/t1-25-2026-11-28/full-after-fix.md)) left three frames over 33 ms that the engine itself caused, one each per 30 minutes. Find out what each one was, and remove it if it is main-thread work.

| Run | Frame | Phase | Time |
| --- | --- | --- | --- |
| Vega 10 fly, 16 chunks | 444342 | `generation` (loader tick on the main thread) | 51.1 ms |
| Vega 10 walk #1, 12 chunks | 345350 | `ticks` (one fixed tick) | 30.8 ms |
| GTX 1660 Ti walk, 12 chunks | 338593 | `prepare` (no batches, no light uploaded) | 31.6 ms |

## Specs

- [performance-budgets.md](../../docs/process/performance-budgets.md): Frame spike
- [T1-25](T1-25-frame-spike-attribution.md): the attribution, the bench route and `spikes-<time>.csv`

## Deliverables

- Finer counters inside the three phases: in `generation`, the columns inserted, meshes taken and jobs started; in `ticks`, physics against the collision cache and prediction; in `prepare`, buffer growth and reallocation. Written to `spikes-<time>.csv`, with no allocation per frame.
- A fix for each spike that is engine work, with a before/after benchmark. A spike shown to be the OS preempting the thread is documented, not fixed.
- A laptop re-run: `scripts\stage1_exit.ps1 -Mode fly -Runs 1` and one walk run.

## Progress (2026-11-29)

- Done (cloud): finer counters in `spikes-<time>.csv`, 18 columns after the existing ones:
  - inside the loader (`LoaderCost`): `unload_ms`, `apply_ms`, `scan_ms`, `submit_ms`, `longest_submit_ms`, `applied`, `candidates`, `light_jobs`, `mesh_jobs`, `meshes_dropped`;
  - inside the ticks: `tick_input_ms` (the route), `tick_physics_ms`, `tick_send_ms`;
  - inside `prepare` (`PrepareCost`): `visibility_ms`, `cull_ms`, `boxes_ms`, `terrain_ms`, `visible`.
- Done (cloud): `cargo run --release -p client --example update_route -- [seconds] [radius] [threshold_ms]` flies the bench route without a GPU and prints every frame whose main-thread work is over the threshold, split by these counters.
- Found and fixed on the VM: unloading a row of 37 columns at 16 chunks took **8–13.7 ms** in one frame. `WorldLight::remove_column` scanned every lit section (≈ 33,000) once per column. `remove_column_in` removes the column's 24 sections by key; the scan stays as the reference, and a test compares them. Benchmark `light/world_light_unload_row` (VM, 2 runs): 3.5–4.7 ms → 22–23 µs per row. Route on the VM (180 s at 16 chunks, 1 run each): `update` max 13.7 → 7.6 ms, p99.9 6.7 → 2.3 ms, frames over 8 ms 6 → 0.
- Not explained yet: the laptop's 51 ms `generation` frame had no columns unloaded, so this fix is not its cause. Neither the 31 ms tick nor the 32 ms `prepare` shows on the VM (tick max 1.05 ms). The laptop re-run with the new counters decides.
- The cave-culling copy of the loader's visibility no longer allocates a new map every frame. `cave_visible` itself still allocates its queue and sets each frame; that is left as is until a counter shows it matters.
- Next (owner's laptop): `powershell -File scripts\stage1_exit.ps1 -Mode fly -Runs 1` and `powershell -File scripts\stage1_exit.ps1 -Runs 1` (walk), on this branch or on `main` after the merge. Send the `spikes-*.csv` and `summary-*.txt`.
- Done (laptop `fly` re-run, 2026-11-29): `fly` (16 chunks) passed on both Vega 10 (`305.0 FPS`, `1% low 137.2`, 8 spikes — all `outside`/`acquire`/`present`/`submit`, 0 engine-caused) and GTX 1660 Ti (`352.8 FPS`, `1% low 159.6`, 3 spikes — all `present`/`submit`). Recorded in [t1-26-2026-11-29/summary.md](../../docs/research/t1-26-2026-11-29/summary.md). Note: `Vega 10 walk` hung for ~2 h without exiting and was stopped.

## Acceptance criteria

- [ ] Each of the three spikes is explained by a finer counter or shown to be outside the engine.
- [ ] The engine causes found are fixed, each with a before/after number.
- [x] A 30 min fly run at 16 chunks on the Vega 10 with no engine-caused frame over 33 ms.

## Out of scope

Driver and power-state pauses, and vsync pacing on switchable graphics.
