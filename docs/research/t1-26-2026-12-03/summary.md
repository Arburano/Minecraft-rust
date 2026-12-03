# T1-26. Laptop walk with 3 worker threads per pool (2026-12-03)

## Machine and conditions

- **Laptop:** ASUS TUF FX505DU (bare metal, Windows 11, 8 logical cores), AC power, display on.
- **GPUs:** AMD Radeon RX Vega 10 (iGPU) and NVIDIA GeForce GTX 1660 Ti, both `Dx12`, `PullingIndexed`, vsync, Default 12 chunks.
- **Change under test:** `worker_threads = 3` in `settings.toml` (client job pool 3 and embedded server generation pool 3, instead of 7 + 7), everything else as in the [2026-12-01 run](../t1-26-2026-12-01/summary.md).
- **Command:** `powershell -ExecutionPolicy Bypass -File scripts\stage1_exit.ps1 -Runs 1` (`walk`, 1800 s after 30 s warm-up). One run per GPU.

## Results (1800 s each)

| Run | Avg FPS | 1% low FPS | p99 / max (ms) | Frames > 33 ms | RAM avg / peak | Files |
| --- | --- | --- | --- | --- | --- | --- |
| Vega 10, 7 + 7 threads (2026-12-01) | 325.6 | 98.6 | 6.39 / 358.79 | 92 | 309 / 327 MiB | [summary](../t1-26-2026-12-01/summary-1796151158.txt) |
| **Vega 10, 3 + 3 threads** | **328.1** | **138.0** | **5.67 / 138.84** | **18** | 315 / 334 MiB | [summary](summary-1796318120.txt), [spikes](spikes-1796318120.csv) |
| GTX 1660 Ti, 7 + 7 threads (2026-12-01) | 375.1 | 129.2 | 6.27 / 96.44 | 29 | 313 / 332 MiB | [summary](../t1-26-2026-12-01/summary-1796152992.txt) |
| **GTX 1660 Ti, 3 + 3 threads** | **395.1** | **202.5** | **4.46 / 37.01** | **2** | 297 / 310 MiB | [summary](summary-1796319953.txt), [spikes](spikes-1796319953.csv) |

## Reading

- The bursts of preempted frames are gone. Before, pure CPU steps over a few hundred items took 100–230 ms (`boxes_ms`, `cull_ms`, `scan_ms`); now they stay under 5 ms in every spike frame except two `scan_ms` frames on the Vega 10 (31.8 ms at frame 100890, 57.1 ms at 341129, no candidates).
- What is left on the Vega 10 is mostly the display path: `present` 5, `outside` 5, `acquire` 4, `submit` 1 (driver and vsync pacing, out of scope), plus `generation` 2 and `saved_reads` 1. The GTX 1660 Ti has 2 frames (`prepare` 37.0 ms, `submit` 34.8 ms).
- One run per GPU: the size of the gain is from single runs, but the direction is clear on both GPUs.
- Not checked yet: whether 3 generation threads keep up with the `fly` route at 16 chunks (terrain arriving late would show as "Loading terrain…" and holes, not as spikes).

## Decision

The default worker count per pool becomes `(cores − 2) / 2`, at least 1 (`client::settings::default_threads`): 3 + 3 on this laptop.
