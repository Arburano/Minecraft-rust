# T1-37. Longest main-thread job submission

- **Status:** needs-owner (code done 2026-12-04, cloud autopilot; ≤ 1 ms check on the laptop)
- **Depends on:** T1-34
- **Owner:** agent (cloud) + laptop

## Goal

`load_rate 16 3` (T1-34) showed a longest single main-thread job submission of about 5 ms. Find which job it is and fix it or split it, so no single submission exceeds 1 ms.

## Deliverables

- `LoadCost::longest_by_kind`: the longest submission per kind (source, generate, light, mesh). `load_rate` prints it, with the longest `Session::update`.
- Cause found: every light job built its private 3 × 3 `WorldMap` on the main thread. `WorldMap::new` allocates a 64 × 64 slot table; that took about 0.3 ms per job and spiked to 3.6–5.8 ms (large allocation, page faults). Cloning the 9 columns takes about 10 µs.
- Fix (`crates/client/src/loading.rs`): the main thread clones the columns into a `Vec`; the worker builds the map.
- Tests: the existing `client` tests (loader light results) are unchanged and green.

## Measured (cloud VM, 4 vCPU, release; VM numbers)

`load_rate 16 3`, 1 run before, 3 after:

| | Before | After |
| --- | --- | --- |
| Main-thread submission, total over ≈ 180 updates | 130.4 ms | 39.2–40.4 ms |
| Longest single submission | 3.3–5.8 ms (light jobs) | 1.5–3.0 ms (any kind) |
| All 1,089 columns ready | 3.1 s | 3.1 s |

The spikes left fall on calls that normally take 3–100 µs (a source call of 3 µs once took 3.0 ms; `pool.submit` is a lock-free send and a wake). On the 4-vCPU VM the main thread shares the cores with 3 generation, 3 mesh and 2 LOD workers, so these are scheduling, not work.

## Owner check

Run `cargo run --release -p client --example load_rate -- 16 3` on the laptop and read the "longest single job by kind" line. If a kind is above 1 ms there, that kind is the follow-up.

## Report

[task-reports/t1-37-main-thread-job-submission.md](../../task-reports/t1-37-main-thread-job-submission.md)
