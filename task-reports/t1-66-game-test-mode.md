# T1-66. Test mode: an automatic run in the real game

Status: part 1 of 2 done (the game side); part 2 (the launcher's "Benchmark" button and the main-menu entry) is next.

## What was done

**Part 1 (2026-12-11):**
- **Scenarios** (`crates/client/src/scenario.rs`, library): a TOML file per scenario in a mod's `data/bench/`; a later mod's file replaces an earlier one of the same name. Fields: seed, route (`fly`, `line`, `circle`, `climb`, `walk`), speed in blocks/s, height above the ground, warm-up, seconds, screenshot times, a slow-frame screenshot threshold, and settings (preset, render distance, far view, smooth lighting, AO, fog, vsync, FPS cap). Every value is range-checked and an error names its field; unknown fields are refused. The run's settings are applied before the GPU starts and never saved.
- **Built-in scenarios** in `mods/core/data/bench/`: `fly-default`, `fly-far-512`, `sprint-line`, `climb-high`, `weak-pc`, `options`.
- **Routes** (`crates/client/src/bench.rs`): the T1-15 square and the T1-25 walk as before, plus `line` (never turns), `circle` (200 blocks' radius, the yaw turns every tick by the arc the speed covers) and `climb` (y 300 for the first half, back down for the second). The speed goes through the fly-speed notches.
- **Recording and output:** each run writes `<data>/bench/<YYYYMMDD-HHMMSSZ>-<scenario>/` with `report.md` (numbers against targets, route with set and measured speed, GPU, settings, chart, screenshots, spike causes), `chart.svg` (frame time over the run; the slowest frame per pixel column, spikes marked; written as text, no new dependency), `frames.csv` with a time column, `spikes.csv`, `summary.txt`, and PNG screenshots at the scenario's times and after slow frames (at most 8). The frame interval that holds a screenshot's readback is left out of the numbers and counted.
- **Command line:** `client --list-scenarios`, `client --test-scenario NAME [--speed N] [--seconds N]`; `--bench-route` now runs through the same code.
- **Docs:** `docs/process/testing-and-benchmarks.md` ("Test mode"), `docs/process/performance-budgets.md` (where laptop numbers come from).

**Tests** (cloud VM): `scenario` unit tests (9): parsing with defaults and settings applied, every range error, overrides, the built-in files load, a later mod replaces a scenario and a broken file is reported, statistics of a known run, the chart against a golden file (`crates/client/tests/data/chart-golden.svg`, checked by eye as a PNG), the report, UTC folder names. `bench` tests: screenshots come due, skip their frame and name the slow frame; an aborted run still writes every file. `cargo test -p client --release`: all pass. `RUSTFLAGS="-D warnings" cargo clippy -p client --all-targets`: clean.

**A real run** (cloud VM, 4 vCPU, Xvfb, software Vulkan llvmpipe; VM numbers, 1 run): `client --test-scenario options --seconds 15` created the world, warmed up 30 s, measured 13 s, took 8 slow-frame screenshots (1280 × 720 PNG, terrain visible), and wrote all files. 6.2 FPS average, every frame over 33 ms, `submit` the longest phase: that is software rendering, not a number about the engine. The circle route was set to 8 blocks/s and flew 9.9 blocks/s (the nearest notch is ×0.80).

## What went wrong

- The first report printed "GPU: GPU: llvmpipe …" (the menu's GPU line already starts with "GPU:"); fixed.
- The first run folder was named with Unix seconds; it now uses the UTC stamp the launcher's reports use.

## Issues encountered

- **Part 2 is not done:** the launcher's "Benchmark" button (run a scenario in the installed version and push its folder, which holds PNGs: the report store takes text only so far), the main-menu "Test mode" entry with scenario, speed and duration, Esc stopping a run and keeping what was recorded, GPU timestamps per frame, loaded-column and far-tile counts per frame, and a screenshot test under software Vulkan in CI.
- **Speed accuracy:** the fly speed moves in ×1.25 notches, so a set speed lands within about ±12 %; the report shows the measured speed next to the set one. A finer control would change the movement protocol (fly-speed steps are sent to the server), which this task does not do.
- **`FLY_BLOCKS_PER_SECOND` = 11** comes from the T1-15 route (×0.5 ≈ 5.5 blocks/s); the VM run measured ≈ 12.4 blocks/s at ×0.8 around a circle. Laptop runs will tell which constant fits; until then the report's measured speed is the number to trust.
