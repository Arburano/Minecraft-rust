# T1-25. Full laptop verification after `upload_light` fix (2026-11-28)

## Machine and conditions

- **Laptop:** ASUS TUF FX505DU (bare metal, Windows 11, AC power plugged in)
- **iGPU:** AMD Radeon(TM) RX Vega 10 Graphics (driver `27.20.1032.2`, `Dx12`, `vsync`)
- **dGPU:** NVIDIA GeForce GTX 1660 Ti (driver `32.0.15.5597`, `Dx12`, `vsync`)
- **Commit:** `5c27641` (includes `2af5c11` batched light index writes)
- **Commands:**
  - `powershell -ExecutionPolicy Bypass -File scripts\stage1_exit.ps1` (`walk`, 12 chunks: 3 × 1800 s Vega 10 + 1 × 1800 s GTX 1660 Ti)
  - `powershell -ExecutionPolicy Bypass -File scripts\stage1_exit.ps1 -Mode fly -Runs 1` (`fly`, 16 chunks: 1 × 1800 s Vega 10 + 1 × 1800 s GTX 1660 Ti)

## Full-run results (1800 s each after 30 s warm-up)

| Run | Start to menu | Avg FPS (≥ 60) | 1% low FPS (≥ 45) | p50 / p99 / max (ms) | Frames > 33 ms (target 0) | RAM avg / peak | Spike causes (longest phase) | Files |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Vega 10 `walk` #1 (12 ch.) | 1871 ms | **312.6** | **130.9** | 3.12 / 5.40 / 581.81 | **9** / 562,629 | 294 / 309 MiB | `outside` 4, `submit` 3, `ticks` 1, `acquire` 1 | [summary](summary-1795882771.txt), [spikes](spikes-1795882771.csv) |
| Vega 10 `walk` #2 (12 ch.) | 1501 ms | **304.4** | **183.6** | 3.27 / 4.84 / 27.28 | **0** / 547,856 | 294 / 310 MiB | — | [summary](summary-1795884604.txt), [spikes](spikes-1795884604.csv) |
| Vega 10 `walk` #3 (12 ch.) | 1664 ms | **301.3** | **157.2** | 3.26 / 4.94 / 520.56 | **8** / 542,273 | 294 / 310 MiB | `outside` 3, `present` 2, `generation` 1, `acquire` 1, `submit` 1 | [summary](summary-1795886437.txt), [spikes](spikes-1795886437.csv) |
| GTX 1660 Ti `walk` (12 ch.) | 2016 ms | **359.7** | **196.6** | 2.68 / 4.46 / 34.48 | **1** / 647,497 | 301 / 317 MiB | `prepare` 1 (34.5 ms) | [summary](summary-1795888270.txt), [spikes](spikes-1795888270.csv) |
| Vega 10 `fly` (16 ch.) | 1443 ms | **296.4** | **146.3** | 3.26 / 5.58 / 53.79 | **1** / 533,514 | 328 / 350 MiB | `generation` 1 (53.8 ms) | [summary](summary-1795890105.txt), [spikes](spikes-1795890105.csv) |
| GTX 1660 Ti `fly` (16 ch.) | 1733 ms | **344.7** | **155.7** | 2.86 / 5.29 / 42.76 | **5** / 620,504 | 334 / 356 MiB | `present` 3, `submit` 1, `outside` 1 | [summary](summary-1795891938.txt), [spikes](spikes-1795891938.csv) |

## Before / after comparison

- **`upload_light` eliminated:** mean `upload_light` over spikes is **0.00 ms** in all 6 runs (down from 73 spikes in 5 min on Vega 10 `fly` and 103 spikes in 5 min on GTX 1660 Ti `fly` in [summary.md](summary.md)).
- **`fly` (16 chunks) 30-min before → after:**
  - Vega 10: 36–189 frames > 33 ms (T1-15) → **1** frame > 33 ms (`generation` 53.8 ms).
  - GTX 1660 Ti: 98 frames > 33 ms (T1-15) → **5** frames > 33 ms (3 `present`, 1 `submit`, 1 `outside`).
- **Power cuts (owner, 2026-11-29):** the power went out twice for a few seconds during these runs; the laptop ran on battery meanwhile. The grouped `submit` / `acquire` pauses of 100–565 ms (walk #1 frames 269333–270681, walk #3 frames 213820–213827) are those power-state changes, not engine work.
- **`walk` (12 chunks) 30-min on Vega 10:** run #2 achieved **0 frames > 33 ms** (`max 27.28 ms`); runs #1 and #3 had 9 and 8 spikes respectively, dominated by OS/GPU driver pauses (`outside`, `submit`, `acquire`, `present`) plus 1 `ticks` (36.4 ms) and 1 `generation` (33.1 ms).
