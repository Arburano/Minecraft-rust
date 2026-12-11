# T1-66. Test mode: an automatic run in the real game

Status: part 1 and part 2a done (the game side, Esc, per-frame counts, the launcher's "Benchmark" button); part 2b (main-menu entry, GPU timestamps, CI screenshot test) is next.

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

**Part 2a (2026-12-11, session_01LdVRbuoPUiy948XHJWSDnb, took over the stale part-1 session):**
- **Esc** during a test run calls `Bench::stop`: the run is marked "stopped with Esc after N of M measured seconds", the watchdog ends it at the next `about_to_wait`, and the folder is written as for any ended run (`crates/client/src/bench.rs`, `app.rs`).
- **Per-frame counts:** `frames.csv` is now `frame,time_s,ms,columns,far_tiles` (columns in the client's world map, far-LOD tiles on the GPU at that frame; the app hands them over with `Bench::world_counts` before each `frame`); `summary.txt` adds the values at the end and their peaks.
- **Launcher "Benchmark"** (`crates/launcher`): a scenario list read from the installed version's `mods/*/data/bench/*.toml` (`scenarios`), `play_scenario` starts the game with `--test-scenario`, and when it exits `latest_bench_run` finds the run's folder (`<data>/bench/<stamp>-<name>`, the whole name after the stamp, written after the start) and `reports::bench_report` turns it into a `bench` report. Reports gained `binaries`: PNG/JPG files written as bytes (no text to scrub), at most 4 MiB each; larger or non-text files are named in `left-out.txt`. A run folder without `report.md` is an error.
- **Tests** (cloud VM): `bench::frames_carry_the_world_counts_and_esc_keeps_the_run`; `reports::a_bench_run_becomes_a_report_with_its_images` (headline, text vs bytes, size cap, the run lookup by whole name and time, the missing `report.md`), `reports::scenarios_are_listed_from_every_mod`.

## What went wrong

- The first report printed "GPU: GPU: llvmpipe …" (the menu's GPU line already starts with "GPU:"); fixed.
- The first run folder was named with Unix seconds; it now uses the UTC stamp the launcher's reports use.

## Issues encountered

- **Part 2a:** the first `latest_bench_run` matched the folder name's suffix, so the scenario `default` would have picked a `fly-default` run; it now compares the whole name after the time stamp (and the test checks it). The Benchmark button was not pressed on a real desktop here (no launcher window in the cloud); the owner's first press is the check.

- **Part 2b is not done:** the main-menu "Test mode" entry with scenario, speed and duration, GPU timestamps per frame, and a screenshot test under software Vulkan in CI.
- **Speed accuracy:** the fly speed moves in ×1.25 notches, so a set speed lands within about ±12 %; the report shows the measured speed next to the set one. A finer control would change the movement protocol (fly-speed steps are sent to the server), which this task does not do.
- **`FLY_BLOCKS_PER_SECOND` = 11** comes from the T1-15 route (×0.5 ≈ 5.5 blocks/s); the VM run measured ≈ 12.4 blocks/s at ×0.8 around a circle. Laptop runs will tell which constant fits; until then the report's measured speed is the number to trust.
