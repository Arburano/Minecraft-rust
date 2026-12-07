# T1-52 report: measurements (graphics option costs, world-map access)

Three cloud autopilot sessions: part 2 by session_01LdVRbvm2sUzZrJoAmyvRFS (and the session before it), part 1, the docs and this report by session_01LdVRbvLwXcAYA2BMkbLKuz.

## What was done

- **Part 2: faster world-map reads** (`crates/world/src/map.rs`, `world` bench `map_walk`):
  - `WorldMap::reader()` returns a `BlockReader` cursor that keeps the last section looked up, so a run of nearby reads costs one lookup per section. Checked against `get_block` in the `world_map` proptest.
  - Numbers (cloud VM, 4 vCPU Xeon 2.3 GHz, 3 runs, VM numbers): coherent 16³ walk `reader().get` 11.4–12.1 µs vs section direct 7.2–7.9 µs (**1.5–1.6×**, target 2× met for coherent reads); random-cell `get_block` stays 2.7–3.0× (memory-bound, one more dependent load); `set_block` 2.0–2.1×. Details in the task file and `performance-budgets.md`.
- **Part 1: frame cost per graphics option** (`crates/client/examples/screenshot.rs`):
  - `OPTIONS=1` with `FRAMES=N`: from the Default profile, each terrain-renderer option off on its own (smooth lighting, AO, both, translucent water, texture filtering) and all four off; two interleaved rounds, lower median kept; prints a Markdown table with CPU (prepare + record) and GPU timestamp medians.
  - The example now applies the Default profile's options before rendering and records the translucent layer as well, so the timed frames match the game's terrain passes (earlier `FRAMES` numbers from this example had no water and flat light).
  - Run on lavapipe (llvmpipe, LLVM 20.1.2; cloud VM, 4 vCPU Xeon 2.3 GHz; radius 12, 1280×720; two runs of 120 frames, one exploratory run of 60 frames without the "both off" case). Table in `docs/process/performance-budgets.md` ("T1-52 graphics option costs"). Main result: smooth lighting and AO together cost ≈ 30–35 % of the GPU pass on lavapipe; either alone costs the same as both, because both run the 9-cell light gather in `terrain_shade`. Translucent water and texture filtering: within noise (±7 %). CPU per option: within noise (≈ 0.05 ms).
  - Cost label: ambient occlusion Low → Medium in `crates/client/src/menu.rs` (the numbers clearly contradict "Low" when smooth lighting is off). Other labels unchanged.
- **Checks:** `cargo fmt --all`; `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`; `cargo test --release -p client -p world` (results in the commit that closes the task; see "Issues").

## What went wrong

- Part 2: shift / mask arithmetic in the map path was tried and reverted (no change beyond VM noise; LLVM already emits shifts). Bench cases for the cursor placed in the `map` binary changed the code generation of the unchanged `get_block` (≈ 33 µs instead of ≈ 24 µs), so they moved to their own binary `map_walk`.
- Part 1: the first run (60 frames) showed "smooth lighting off" alone slightly slower than the baseline and "all off" 33 % faster; a second case (both off) was added to confirm the shared gather, and the shader was read to explain it.
- The session that started part 1 ran out of time before writing code; this session took the stale lock over (88 minutes old).

## Issues encountered

- **Owner check (laptop):** run `FRAMES=300 OPTIONS=1 ADAPTER_NAME=<gpu> cargo run --release -p client --example screenshot -- 12` and put the table into performance-budgets; lavapipe cannot show blending or bandwidth costs, so the translucent-water and texture-filtering labels are still judgments.
- **Follow-up (not done):** AO with smooth lighting off could read only the occupancy instead of the full light gather, which would make AO alone cheap. It is a shader change with a look check, so it is left for a task of its own.
- App-level options (clouds, weather, pack shadows, far LOD, upload and load budgets, resolution scale) are not in the terrain renderer and are not measured by this example.
- Random-cell `get_block` stays at ≈ 2.8× section `get` (target 2×); option (b), a flat section table, was not tried because no hot caller reads random cells.
