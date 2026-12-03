# T1-26. Laptop walk re-run results (2026-12-01)

## Machine and conditions

- **Laptop:** ASUS TUF FX505DU (bare metal, Windows 11, AC power plugged in, display kept on)
- **iGPU:** AMD Radeon(TM) RX Vega 10 Graphics (`Dx12`, `PullingIndexed`, `vsync`, Default 12 chunks)
- **dGPU:** NVIDIA GeForce GTX 1660 Ti (`Dx12`, `PullingIndexed`, `vsync`, Default 12 chunks)
- **Commit:** `be4fcb2`
- **Command:** `powershell -ExecutionPolicy Bypass -File scripts\stage1_exit.ps1 -Runs 1` (`walk`, 12 chunks: 1800 s each after 30 s warm-up)

## Walk route results (1800 s each, Default 12 chunks)

| Run | Avg FPS (≥ 60) | 1% low FPS (≥ 45) | p50 / p99 / max (ms) | Frames > 33 ms | RAM avg / peak | Spike causes (longest phase) | Files |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Vega 10 `walk` | **325.6** | **98.6** | 2.83 / 6.39 / 358.79 | **92** / 586,019 | 309 / 327 MiB | `present` 25 (avg 139.9 ms), `submit` 22 (avg 159.0 ms), `outside` 16 (avg 96.9 ms), `prepare` 10 (avg 109.0 ms), `generation` 9 (avg 87.1 ms), `encode` 5 (avg 105.9 ms), `acquire` 4 (avg 53.9 ms), `ui` 1 (avg 90.5 ms) | [summary](summary-1796151158.txt), [spikes](spikes-1796151158.csv) |
| GTX 1660 Ti `walk` | **375.1** | **129.2** | 2.47 / 6.27 / 96.44 | **29** / 675,193 | 313 / 332 MiB | `present` 16 (avg 45.0 ms), `submit` 6 (avg 52.0 ms), `prepare` 3 (avg 40.0 ms), `outside` 3 (avg 44.8 ms), `generation` 1 (avg 52.4 ms) | [summary](summary-1796152992.txt), [spikes](spikes-1796152992.csv) |

## Mean phase over spikes (ms)

- **Vega 10:** `generation` 9.18; `ticks` 0.09; `ui` 1.75; `upload_light` 0.01; `prepare` 13.48; `acquire` 4.42; `encode` 5.46; `submit` 32.44; `present` 38.00; `outside` 17.49.
- **GTX 1660 Ti:** `generation` 2.31; `ticks` 0.23; `ui` 0.16; `upload_light` 0.00; `prepare` 4.39; `acquire` 0.06; `encode` 0.45; `submit` 10.65; `present` 23.22; `outside` 4.68.

## Notes from finer counters

- **`ticks`:** remained near zero across both runs (mean over spikes 0.09 ms on Vega 10, 0.23 ms on GTX 1660 Ti; no `ticks`-caused spikes).
- **`prepare` and `generation`:** on both GPUs, `prepare` spikes occurred with normal `visible` counts (~94–132 chunks) and `generation` spikes occurred mostly with `unloaded_columns = 0` / `applied = 0` (e.g. Vega 10 frames `40261` `boxes_ms = 231.2 ms`, `40317` `terrain_ms = 38.5 ms`, `40675` `scan_ms = 16.3 ms` + `cull_ms = 11.0 ms` + `boxes_ms = 13.1 ms`, `40749` `boxes_ms = 63.1 ms`), clustered alongside multi-hundred-millisecond `present`/`submit`/`outside` stalls.
