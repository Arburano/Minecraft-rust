# T1-26 (cloud part): single engine spikes left after T1-25

## What was done

**Counters** (no allocation per frame; plain `Copy` structs overwritten every call):

- `client::loading::LoaderCost` (`Loader::last_cost`), in `UpdateCost::loader_detail`:
  - time in unload, apply, scan and submit;
  - the longest single submission;
  - columns unloaded, mesh chunks dropped, results applied, candidates;
  - light and mesh jobs submitted, columns taken from the source.
- `client::session::TickCost` (`Session::last_tick_cost`): the physics step, and the prediction history plus sending.
- `view::PrepareCost` (`WorldView::last_prepare_cost`):
  - copying the visibility, the cave culling and frustum, the boxes, the terrain renderer;
  - the number of visible mesh chunks.
- `App::frame` also times the route's input in each tick.
- `spikes-<time>.csv` gets 18 new columns after the old ones, so older tools still read the first part.

**Reproduction without a GPU:** `crates/client/examples/update_route.rs`.

- It flies the bench route (seed 12345, 12 blocks above the ground, ≈ 5.5 blocks/s, a turn every 1,000 blocks) in a single-player session, at 60 frames per second and 20 TPS.
- It prints the `update` and tick distributions, and every frame over the threshold split by the counters.

**Fix: unloading light by key.**

- The route showed frames of 8–13.7 ms whose time was all in `unload`, with 37 columns each: a row leaving the kept area at 16 chunks.
- `WorldLight::remove_column` ran `retain` over every lit section (≈ 33,000 at 16 chunks) once per column, so a row cost 37 full scans.
- The new `remove_column_in(pos, bounds)` removes the column's sections by key.
- `remove_column` stays as the reference. `light/tests/world_light.rs` checks that both leave the same light: unlit sections in between, and a column that was never loaded.
- `Loader` (unload and `clear`) uses the new one.

**Also:** the copy of the loader's visibility for cave culling reuses one map instead of building a new `HashMap` every frame.

**Numbers** (cloud VM, 4 vCPU; VM numbers, not a laptop):

| Measurement | Before | After | Runs |
| --- | --- | --- | --- |
| `light` bench `world_light_unload_row`, 37 columns out of 37 × 37 × 24 lit sections | 3.5–4.7 ms | 22–23 µs | 2 runs |
| `update_route 180 16`: `update` max | 13.7 ms | 7.6 ms | 1 run each |
| `update_route 180 16`: `update` p99.9 | 6.7 ms | 2.3 ms | 1 run each |
| `update_route 180 16`: frames over 8 ms | 6 | 0 | 1 run each |

- In both route runs `update` p50 is 0.2 ms. p99 is 2.0–2.1 ms: that is the loader's 2 ms submission budget, as designed.
- The 7.6 ms frame after the fix was all in `scan`, with no candidates; the scan normally takes 0.1–0.6 ms. On a VM this looks like the vCPU being descheduled, not like work.
- The tick never went over 1.05 ms on the VM.

**Checks:**

- `cargo fmt --all`;
- clippy with `-D warnings` on the workspace and on `-p client --no-default-features`;
- `cargo test --workspace`.

## What went wrong

- My first guess for the laptop's 51 ms `generation` frame was this unload. The laptop's CSV row has `unloaded_columns` = 0 for that frame, so the unload fix is real (8–13.7 ms frames on the VM), but it does not explain that frame.

## Issues encountered

- The three laptop spikes are not explained yet: `generation` 51 ms with no unload, the 31 ms tick and the 32 ms `prepare`. The VM shows none of them as work. The laptop re-run with the new counters is what decides; the task stays in progress.
- `cave_visible` still allocates its queue and its sets every frame (render crate). This is left until `cull_ms` shows it matters.
- A candidate if the counters point at preemption: in single-player the embedded server's threads run at normal priority next to the client's main thread on a 4-core, 8-thread CPU. That would be a separate decision, so no change was made here.

## Update 2026-12-03: worker threads

- **What was done:** the owner's walk runs of 2026-12-01 showed bursts of frames where pure CPU steps took 100–230 ms, so the main thread was preempted. Both job pools already ran at low priority, but in single-player they had `cores − 1` workers each (7 + 7 on 8 cores). An A/B walk run on the laptop with 3 + 3 (`worker_threads = 3`, 1 run per GPU, bare metal): frames over 33 ms 92 → 18 (Vega 10) and 29 → 2 (GTX 1660 Ti), 1% low 98.6 → 138.0 and 129.2 → 202.5 FPS ([summary](../docs/research/t1-26-2026-12-03/summary.md)). The default is now `(cores − 2) / 2` per pool (`client::settings::default_threads`), with a test. `cargo test -p client` passed on the VM.
- **What went wrong:** lowering the workers' priority alone (done earlier) was not enough on Windows; the number of threads was the cause.
- **Issues encountered:** not yet checked that 3 generation threads keep up on the fly route at 16 chunks; the owner's next laptop run. The remaining Vega 10 spikes are mostly `present`/`acquire`/`outside` (driver and display pacing, out of scope) and two `scan_ms` frames of 32 and 57 ms that are not explained.
