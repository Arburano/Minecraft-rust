# Stage 2 exit measurement, 2026-12-25

- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical CPUs, linux x86_64, cloud VM (4 vCPU, shared with other build agents), trial run
- Commit 2283dbf; rustc 1.97.1 (8bab26f4f 2026-07-14); release build
- Load: 200 bots, 10 groups, mix walk,fly,build = 8,0,2, warm-up 200 s, 60 s measured, 1 run(s); server and bots are two processes on this machine, over loopback

## Verdict: TRIAL (not the exit shape); some checks failed

The exit shape is at least 200 bots, 3 runs, 8 logical CPUs, a release build.

| Check | Worst run | Result |
| --- | --- | --- |
| every bot joined and stayed | 0 failed | pass |
| 200 players in every measured tick | 200 | pass |
| server tick p99 <= 25 ms | 34.71 ms | FAIL |
| received per player <= 50 kbit/s (with UDP/IP headers) | 114.4 kbit/s (busiest bot) | FAIL |
| <= 20 other players and entities in view | 20 | pass |
| groups arrived (within 72 blocks of home) | 76 blocks | FAIL |
| bot loop kept up (>= 19 ticks/s) | 20.0/s | pass |

## Load runs

| Run | Tick p50 / p95 / p99 / max, ms | Ticks | Regions | Received p50 / p95 / max, kbit/s (payload) | With headers, max | Sent p50, kbit/s | Columns while measuring, total | Server memory idle / end, MB | Server cores | Bot memory, MB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 11.02 / 22.13 / 34.71 / 290.15 | 1183 | 8 | 59.3 / 85.1 / 105.9 | 114.4 | 14.7 | 2589 | 10 / 538 | 0.84 | 959 |

## Capacity of one region

`region_load`: all players in one region and in view of each other, walking; no network; 30 s per step, 1 run.

| Players | Tick p50, ms | Tick p99, ms |
| --- | --- | --- |
| 100 | 3.32 | 8.67 |
| 200 | 15.59 | 23.09 |
| 300 | 25.72 | 39.13 |

Capacity at p99 <= 25 ms: between 200 and 300 players (p99 23.09 and 39.13 ms).
