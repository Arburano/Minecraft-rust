# T1-26. Laptop re-run results (2026-11-29)

## Machine and conditions

- **Laptop:** ASUS TUF FX505DU (bare metal, Windows 11, AC power plugged in)
- **iGPU:** AMD Radeon(TM) RX Vega 10 Graphics (driver `27.20.1032.2`, `Dx12`, `vsync`)
- **dGPU:** NVIDIA GeForce GTX 1660 Ti (driver `32.0.15.5597`, `Dx12`, `vsync`)
- **Commit:** `4e8f92b` (PR #45, includes `24afbc3` `remove_column_in` and finer counters)
- **Command:** `powershell -ExecutionPolicy Bypass -File scripts\stage1_exit.ps1 -Mode fly -Runs 1` (`fly`, 16 chunks: 1800 s each after 30 s warm-up)

## Fly route results (1800 s each, High 16 chunks)

| Run | Avg FPS (≥ 60) | 1% low FPS (≥ 45) | p50 / p99 / max (ms) | Frames > 33 ms | RAM avg / peak | Spike causes (longest phase) | Files |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Vega 10 `fly` | **305.0** | **137.2** | 3.15 / 5.56 / 389.13 | **8** / 548,944 | 342 / 365 MiB | `outside` 3 (avg 37.2 ms), `acquire` 2 (avg 259.6 ms), `present` 2 (avg 85.9 ms), `submit` 1 (avg 33.8 ms) | [summary](summary-1795969392.txt), [spikes](spikes-1795969392.csv) |
| GTX 1660 Ti `fly` | **352.8** | **159.6** | 2.73 / 5.47 / 92.44 | **3** / 635,031 | 334 / 357 MiB | `present` 2 (avg 63.0 ms), `submit` 1 (avg 58.5 ms) | [summary](summary-1795971226.txt), [spikes](spikes-1795971226.csv) |

## Assessment

- **Zero engine-caused spikes on `fly` (16 chunks):** on both Vega 10 and GTX 1660 Ti, every frame > 33 ms was in `outside`, `acquire`, `present`, or `submit`. Mean `generation` over spikes was 1.18 ms (Vega 10) and 0.33 ms (GTX 1660 Ti); `prepare` was 1.06 ms / 0.53 ms; `ticks` was 0.03 ms / 0.00 ms; `upload_light` was 0.00 ms.
- **Note on `walk` (`-Runs 1`):** the subsequent `Vega 10 walk` run started at 19:54 and kept running for ~2 hours (~7500 s CPU) without finishing or writing `summary-*.txt` (the temporary world `stage1-exit-route-1795971251` continued updating on disk), so it was stopped by the owner.
