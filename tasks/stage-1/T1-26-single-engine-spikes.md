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
- Walk hang (cloud, 2026-11-29): not reproduced. `update_route 600 12 20 walk` (the bench's walk route without a GPU, VM, 1 run) kept playing for all 630 s: never "not playing", `update` max 12.4 ms, no frame over 20 ms. A bench run had no way to end except by measuring its seconds, so it waited forever when frames stopped reaching `present` (a minimized window or the display turned off: acquire fails and the frame returns early) or when the world closed. The bench now has a watchdog:
  - it gives the run up when the world closes, when the player is not playing 5 minutes after the world opened, or when no frame is presented for 30 s;
  - the reason is the first line of the summary (`RUN ABORTED: …`), with the player's state;
  - it prints a progress line every minute.
- Next (owner's laptop): the walk run again (`powershell -File scripts\stage1_exit.ps1 -Runs 1`), with the display kept on. If it stops, the console and the summary say why.
- Done (laptop `world_light` test & headless `update_route`, 2026-11-30): `removing_a_column_by_key_matches_the_reference_scan` passed (`1 passed; 0 failed`); `cargo run --release -p client --example update_route` (`120 s` after `30s` warm-up, radius `16`, 3 worker threads) ran 7,053 frames with `update` p50 `0.31 ms` / p99 `1.81 ms` / p99.9 `2.13 ms` / max `3.34 ms`, `ticks` max `0.08 ms`, and `0` frames over `8 ms`. Recorded in [t1-26-2026-11-29/summary.md](../../docs/research/t1-26-2026-11-29/summary.md).
- Done (laptop `walk` re-run, 2026-12-01): `scripts\stage1_exit.ps1 -Runs 1` completed cleanly on both Vega 10 (`325.6 FPS`, `1% low 98.6`, 92 spikes > 33 ms) and GTX 1660 Ti (`375.1 FPS`, `1% low 129.2`, 29 spikes > 33 ms). `ticks` had 0 spikes; `prepare`/`generation` spikes occurred with normal `visible` counts and `unloaded_columns = 0` alongside `present`/`submit`/`outside` stalls. Recorded in [t1-26-2026-12-01/summary.md](../../docs/research/t1-26-2026-12-01/summary.md).
- Analysis of the 2026-12-01 walk (cloud, 2026-12-03):
  - The spikes come in bursts: on the Vega 10, 54 of 92 are in frames 40,000–80,000 (about 2–4 minutes into the run); the rest are spread thinly.
  - In many spike frames a step that is pure CPU work over a few hundred items took hundreds of times its usual time: `boxes_ms` 231 ms with 98 visible chunks (frame 40261; usually ≈ 0.1–0.2 ms), `cull_ms` 119 ms (74371), `scan_ms` 120 ms with no candidates (41545). Such a step cannot take that long while its thread runs, so the main thread was not running: it was preempted.
  - A possible engine cause: too many busy threads. In single-player the client job pool has `cores − 1` workers (7 on the laptop's 8 logical cores), the embedded server's generation pool has the same count again (`SessionConfig::threads`), plus 2 region threads, the main thread and the driver's threads. While walking, generation keeps them busy, and the OS shares 8 cores among ≈ 17 busy threads.
  - Next (owner's laptop): an A/B walk run with fewer workers: set `worker_threads = 3` in `%APPDATA%\voxel-engine\settings.toml` (it sets both pools), run `powershell -File scripts\stage1_exit.ps1 -Runs 1`, then set it back to `0`. If the bursts go away, the fix is to split the cores between the two pools and lower the workers' priority; if not, the stalls are outside the engine (driver, power states, background programs).
- Done (laptop A/B walk, 2026-12-03, `worker_threads = 3`): Vega 10 92 → **18** frames over 33 ms (1% low 98.6 → 138.0, max 358.8 → 138.8 ms); GTX 1660 Ti 29 → **2** (1% low 129.2 → 202.5, max 96.4 → 37.0 ms). The preemption bursts are gone; what remains is mostly `present`/`acquire`/`outside`. Recorded in [t1-26-2026-12-03/summary.md](../../docs/research/t1-26-2026-12-03/summary.md).
- Fix (cloud, 2026-12-03): the default worker count per pool is `(cores − 2) / 2`, at least 1 (`client::settings::default_threads`; 3 + 3 on 8 cores) instead of `cores − 1` each. Test `default_threads_leave_two_cores_and_split_the_rest`.
- Next (owner's laptop): set `worker_threads` back to `0` (the new default gives 3 on this laptop) and run the fly route, `powershell -File scripts\stage1_exit.ps1 -Mode fly -Runs 1`, to check that 3 generation threads keep up at 16 chunks.

## Acceptance criteria

- [x] Each of the three spikes is explained by a finer counter or shown to be outside the engine (main-thread preemption by too many worker threads, 2026-12-03).
- [x] The engine causes found are fixed, each with a before/after number (unload scan 2026-11-29; worker threads 2026-12-03).
- [x] A 30 min fly run at 16 chunks on the Vega 10 with no engine-caused frame over 33 ms.

## Out of scope

Driver and power-state pauses, and vsync pacing on switchable graphics.
