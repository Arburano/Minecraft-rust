# T2-09: stage 2 exit measurement (cloud part: the harness)

## What was done

- **One command:** `cargo run -p client --release --bin stage2-exit` ([how to run and read it](../docs/research/stage-2-exit-harness.md)). It runs three load runs (the T2-05 bots against a server in a second process of the same binary) and the one-region capacity ladder (the T2-06 `region_load` example), and writes `docs/research/stage-2-exit-<date>/` with `summary.md` (verdict, criteria table, numbers) and the raw files.
- `crates/client`: `src/bin/stage2-exit.rs` (new); `bots` reports the achieved bot tick rate, the receive rate including UDP/IP headers (datagram count × 28 B) and a `done` phase; `NetStats::datagrams`.
- Tests: unit tests of the verdict, the server-process line, the capacity reading and the date; `tests/stage2_exit.rs` runs a 4-bot load run end to end. `cargo fmt`, clippy of `client` with `-D warnings`, `cargo test -p client` (run before the last two changes; the harness, its smoke test and the bot smoke test again after them).

### Trial runs (cloud VM, **not** the exit measurement)

Intel Xeon 2.30 GHz, **4 vCPU**, shared with other agents that were building during the runs (load average 4–12), release build, loopback, server and bots on the same CPUs. 200 bots, 10 groups, mix 8,0,2, warm-up 200 s, 60 s measured, **1 run each**. Folders: [`stage-2-exit-2026-12-25-vm-trial`](../docs/research/stage-2-exit-2026-12-25-vm-trial/summary.md) (server defaults) and [`…-lod-ahead-0`](../docs/research/stage-2-exit-2026-12-25-vm-trial-lod-ahead-0/summary.md) (`--lod-ahead 0`).

| | Server defaults | `--lod-ahead 0` |
| --- | --- | --- |
| Bots joined / failed | 200 / 0 | 200 / 0 |
| Tick p50 / p99 | 11.02 / 34.71 ms | 3.44 / 6.58 ms |
| Received p50 (payload, all bots) | 59.3 kbit/s | 20.5 kbit/s |
| Busiest bot without column streaming, with headers | 68.4 kbit/s | 30.9 kbit/s |
| Busiest bot overall, with headers | 114.4 kbit/s | 86.6 kbit/s |
| Server cores in use / memory at end | 0.84 / 538 MB | 0.22 / 149 MB |

One region (`region_load`, no network, 30 s per step, 1 run, server defaults): 100 players p99 8.67 ms, 200: 23.09 ms, 300: 39.13 ms, so the capacity on this VM is between 200 and 300.

The two trial summaries were written before the traffic check was limited to bots without streaming (and the first one before the "groups apart" distance became 100 blocks), so their verdict tables differ from what the harness writes now; the numbers above for bots without streaming come from their CSV files.

## What went wrong

- The first trial failed "groups arrived" at 76 blocks against a limit of 72 (1.5 × roam): a walker's detour, not an unfinished journey. The check is now about what matters, that groups stay apart (within 100 blocks of home, a quarter of the spacing).
- The traffic check first took the busiest of all bots, including bots that were streaming columns, which the exit criterion excludes. It now takes the bots without streaming and still shows the figure for all.

## Issues encountered

- **Traffic is over budget with server defaults, on a fresh world.** A temporary message count with 20 bots showed `LodSectionsChanged` dominating the reliable events. The server sends it to every player (`server/src/game.rs`), also to clients that never request voxel LOD sections; on a fresh world, generation ahead (T1-59) produces changes constantly. With 20 bots (1 run each, 30 s): received p50 80.8 kbit/s by default, 36.0 with `--lod-ahead 0`. T2-05 measured 19.4 kbit/s p50 before T1-59. **Follow-up (needs a task):** send the announcements only to players that asked for voxel sections (and in range), then measure again. `LodChanged` is broadcast the same way and should be checked with it.
- The tick difference between the two trials (p99 34.7 against 6.6 ms) is one run each on a shared VM with changing load, so it does not prove how much of it is generation ahead; the difference in server CPU time and memory is large enough to look into with the follow-up.
- **The owner's part** is open: run the harness on the 8-core machine, commit the folder, record the exit decision. Doing the traffic follow-up first is advisable, or the default run is likely to fail the 50 kbit/s check.
- Bots and server share the machine in the one-command run (the two-machine path is documented, without a verdict table).
- The capacity ladder has no network in it (as in T2-06), and one run per step.
