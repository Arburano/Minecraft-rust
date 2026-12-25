# Stage 2 exit measurement, 2026-12-25

- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical CPUs, linux x86_64, cloud VM (4 vCPU, shared with other build agents), trial run
- Commit f5510dc; rustc 1.97.1 (8bab26f4f 2026-07-14); release build
- Load: 200 bots, 10 groups, mix walk,fly,build = 8,0,2, warm-up 200 s, 60 s measured, 1 run(s); server and bots are two processes on this machine, over loopback
- Server voxel LOD generation ahead: 0 columns

## Verdict: TRIAL (not the exit shape); some checks failed

The exit shape is at least 200 bots, 3 runs, 8 logical CPUs, a release build.

| Check | Worst run | Result |
| --- | --- | --- |
| every bot joined and stayed | 0 failed | pass |
| 200 players in every measured tick | 200 | pass |
| server tick p99 <= 25 ms | 6.58 ms | pass |
| received per player <= 50 kbit/s (with UDP/IP headers) | 86.6 kbit/s (busiest bot) | FAIL |
| <= 20 other players and entities in view | 19 | pass |
| groups apart (every bot within 100 blocks of its home) | 72 blocks | pass |
| bot loop kept up (>= 19 ticks/s) | 20.0/s | pass |

## Load runs

| Run | Tick p50 / p95 / p99 / max, ms | Ticks | Regions | Received p50 / p95 / max, kbit/s (payload) | With headers, max | Sent p50, kbit/s | Columns while measuring, total | Server memory idle / end, MB | Server cores | Bot memory, MB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 3.44 / 5.05 / 6.58 / 28.38 | 1195 | 9 | 20.5 / 46.2 / 75.7 | 86.6 | 12.7 | 2532 | 10 / 149 | 0.22 | 995 |
