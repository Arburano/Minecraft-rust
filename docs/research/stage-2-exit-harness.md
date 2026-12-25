# Stage 2 exit harness (T2-09)

One command measures the stage 2 exit criterion of the [roadmap](../process/roadmap.md) (200 bots on one node of 8 cores, tick ≤ 25 ms p99, ≤ 50 kbit/s per player) and the capacity of one region.

## How to run

On the machine that is to be measured, in the repository, with other programs closed and the laptop plugged in:

```text
cargo run -p client --release --bin stage2-exit -- --label "desktop, idle"
```

It needs no other setup: no server to start, no assets, no network beyond loopback. It takes about 25 minutes plus the build (three load runs of about 6 minutes, then the capacity ladder of about 1–2 minutes per step). The results go to `docs/research/stage-2-exit-<UTC date>/` (a new `-2`, `-3` folder if it exists). Commit that folder; the exit decision is yours.

| Option | Default | Meaning |
| --- | --- | --- |
| `--count`, `--groups`, `--mix` | 200, 10, `8,0,2` | bots, their groups (homes 400 blocks apart), weights of walk, fly, build |
| `--warmup`, `--seconds`, `--runs` | 200, 120, 3 | seconds before and during the measurement, load runs (0 skips them) |
| `--capacity`, `--capacity-seconds` | `100,200,300,400,600`, 30 | player counts of the one-region ladder (`none` skips it) |
| `--lod-ahead` | the server's default | columns of voxel LOD generated ahead; `0` turns it off |
| `--out`, `--label` | | report folder, a note on the machine |

A quick check that everything works (about 2 minutes plus the build):

```text
cargo run -p client --release --bin stage2-exit -- --count 40 --groups 2 --warmup 60 --seconds 20 --runs 1 --capacity 100 --capacity-seconds 10
```

## What it does

1. **Load runs** (`client::bots`, T2-05). The harness starts the server as a second process of itself (offline mode, loopback, seed 7, a fresh world in the temporary folder), then the bots. The server reports tick percentiles, memory and CPU time over exactly the measured window.
2. **Capacity ladder** (`cargo run -p server --release --example region_load -- N 1 30`, T2-06): N simulated players in one region, all in view of each other, walking, without the network. It stops at the first count whose tick p99 is over 25 ms.

## How to read `summary.md`

The verdict is `PASS` or `FAIL` only for the exit shape (≥ 200 bots, 3 runs, ≥ 8 logical CPUs, release build); anything else is marked `TRIAL`. Every check takes the worst run.

| Check | If it fails |
| --- | --- |
| every bot joined and stayed | see `run-N-bots.txt` (errors) |
| all players in every measured tick | the server lost players |
| server tick p99 ≤ 25 ms | the criterion itself; look at p50 against p99 (steady load or spikes) and at "server cores" |
| received per player ≤ 50 kbit/s in steady state | the criterion itself. The busiest bot among those that received no column while measuring (the criterion excludes chunk streaming), QUIC UDP payload plus 28 bytes of IPv4/UDP header per datagram (computed, not captured; loopback). Fails also if fewer than half of the bots were free of streaming. The table of load runs gives the figure with streaming bots too |
| ≤ 20 other players and entities in view | the groups overlap: use more groups |
| groups apart (within 100 blocks of home) | the warm-up was too short: raise `--warmup` |
| bot loop kept up (≥ 19 ticks/s) | the bots were the bottleneck and the server was under-loaded: the run does not count; use a second machine |

The capacity ladder is one run per step: treat a count near the limit as approximate (run it again with `--runs 0 --capacity 200,220,250`).

## Known: voxel LOD announcements on a fresh world

Every run starts a fresh world, so the server generates voxel LOD sections ahead of the players (T1-59) and sends `LodSectionsChanged` to every player, including clients that never asked for sections. On the trial VM this was about half of the received traffic. Run once more with `--lod-ahead 0` to see the traffic without it (the measurement of record stays the default; see the [report](../../task-reports/t2-09-stage-2-exit-measurement.md)).

## Limits of the one-machine run

- Bots and server share the CPU. This makes the tick result conservative, but the bots can take cores from the server. If the machine has more than 8 logical CPUs, the server still uses all of them (80 % for region ticks); to hold it to 8 cores, restrict the whole command (Linux: `taskset -c 0-7 cargo run …`; Windows: `start /affinity FF cargo run …` in `cmd`).
- Loopback has no loss or delay.

**Two machines** (server alone on the 8-core machine): use the T2-05 binaries instead, in [testing-and-benchmarks.md](../process/testing-and-benchmarks.md) ("Load runs with bots"), with `server --offline --bind <LAN address> --stats-out server-stats.txt --stats-warmup 210` and stop the server as soon as the bots finish. That path gives no verdict table.
