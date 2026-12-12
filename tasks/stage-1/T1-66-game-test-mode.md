# T1-66. Test mode: an automatic flight benchmark in the real game

- **Status:** needs-owner (check on the laptop: the menu entry and the launcher's Benchmark button once each)
- **Depends on:** T1-65 (reports are pushed by the launcher); builds on the T1-15 / T1-25 bench route (`client --bench-route`)
- **Owner:** agent (cloud); the runs on the laptop are the owner's checks

## Goal

The owner presses one button and the game tests itself on the real machine (owner request, 2026-12-11):
1. the character flies a route by itself, at a chosen speed and settings;
2. the game records the frame times as a chart and takes screenshots;
3. the report goes back to the repository.

Many `needs-owner` rows only wait for such numbers and pictures: T1-28, T1-36, T1-37, T1-52, T1-60 and the stage 1 exit (T1-15).

## Deliverables

1. **Scenarios** in a file (`mods/core/data/bench/*.toml`, so new ones need no code), each with:
   - seed and world;
   - route: `fly` (a square, as T1-15), `line` (straight out, as fast as the far view loads), `circle`, `climb` (up to y 300 and back, T1-47), `walk`;
   - speed in blocks per second, the warm-up, the duration;
   - the settings to use: preset, render distance, far view, smooth lighting, shader pack, and so on;
   - screenshot points (seconds or positions).

   Built-in scenarios:
   - `fly-default`;
   - `fly-far-512` (T1-60's check);
   - `sprint-line`;
   - `climb-high` (T1-47);
   - `weak-pc`;
   - `options` (T1-52's per-option costs).
2. **Recording.** Per frame:
   - CPU frame time and main-thread costs (the existing bench columns);
   - GPU time (timestamps, where supported);
   - loaded columns, far tiles, memory.

   At the end:
   - p50, p95 and p99 frame time, 1 % lows, spikes over 33 ms with their causes (T1-25);
   - an **FPS chart** as an SVG image (no new dependency: written as text), frame time over route time with the spikes marked;
   - **screenshots** at the scenario's points, as PNG, plus one at every spike over 100 ms.
3. **Report.** A folder:
   - `report.md` with the summary, the chart, the screenshots and the machine;
   - `frames.csv`;
   - the screenshots.

   It goes into `<data>/bench/<time>-<scenario>/`. The launcher (T1-65) pushes it to `test-reports`.
4. **Starting it:**
   - from the launcher: a "Benchmark" button with a scenario list;
   - from the game: a "Test mode" entry in the main menu, with the scenario, speed and duration;
   - command line: `client --test-scenario <name> [--speed N] [--seconds N]`.

   Esc stops the run and writes what was recorded.
5. **Tests:**
   - scenario parsing and validation;
   - a short headless run that writes `frames.csv` and `report.md`;
   - the SVG chart of a known series (golden file);
   - a screenshot taken under software Vulkan in CI.
6. **Docs:** `performance-budgets.md` (how laptop numbers arrive now), the task report.

## Progress

- **Part 1 (2026-12-11, done):** scenarios and their files, the routes, speed, settings, recording, chart, screenshots, the report folder, `client --test-scenario`, docs, tests. Report: `task-reports/t1-66-game-test-mode.md`.
- **Part 2a (2026-12-11, done):** Esc ends a run and keeps what was recorded; `frames.csv` carries loaded columns and far tiles per frame; the launcher's scenario list and "Benchmark" button run the installed game on a scenario and file its folder (screenshots as bytes) as a `bench` report on `test-reports`.
- **Part 2b (2026-12-12, done):** the main-menu "Test mode" entry (scenario, speed, duration; the run's settings for the run only, back to the menu after), whole-frame GPU time per frame (`gpu_ms` in `frames.csv`, GPU p50 / p95 / longest in the report), a screenshot test through the game's readback and PNG writer under software Vulkan in CI.
- **Owner check:** start "Test mode" from the main menu once and press the launcher's "Benchmark" once on the laptop; the first `test-reports` run gives the laptop numbers several `needs-owner` rows wait for.
- ~~Part 2 (was):~~ the launcher's "Benchmark" button (binary files in reports), the main-menu "Test mode" entry, Esc keeps a partial run, GPU timestamps and loaded-column / far-tile counts per frame, a screenshot test under software Vulkan in CI.
