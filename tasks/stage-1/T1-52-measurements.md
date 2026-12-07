# T1-52. Measurements: graphics option costs and world-map access

- **Status:** needs-owner (cloud part done; laptop run of part 1 open)
- **Depends on:** T1-50
- **Owner:** agent (cloud autopilot); laptop run for part 1

## Goal

1. **Frame cost per graphics option.** The T1-48 / T1-50 cost labels are judgments. Add a `client` example or bench mode that renders the bench route with each Advanced-graphics option on and off and prints the CPU frame time and the GPU timestamp ms per option. Run it on lavapipe (VM numbers, marked as such) and put the table in `docs/process/performance-budgets.md`. Change a cost label only where the numbers clearly contradict it. The laptop run is an owner check.
2. **Faster world-map `get_block` / `set_block`.** Target: within 2× of direct section `get` / `set` (performance-budgets "World map get/set"). Use a per-caller column cache or a batch API, benchmarked before and after.

## Findings so far

- **Baseline** (cloud VM, Intel Xeon 2.3 GHz, 4 vCPU, `cargo bench -p world --bench map -- world_map`, 3 runs, 4,096 random cells over 64 columns; VM numbers):
  - `section_get_4096` 7.9–8.5 µs, `map_get_4096` 24.7–27.9 µs: **≈ 3.0–3.3×** (target 2×);
  - `section_set_4096` 74–87 µs, `map_set_4096` 153–178 µs: **≈ 2.0×** (already about at the target on this VM; T1-01 measured 2.4×).
- **Tried and reverted:** shift / mask arithmetic in `Column::get`, `WorldMap::get_block` and an unsigned-compare `WorldBounds::section_index`: map get 24.5–27.1 µs (3 runs), no change beyond VM noise. LLVM already turns the euclidean div / rem by 16 into shifts. The gap is memory, not arithmetic.
- **Where the time goes:** the map path has one more dependent load than the direct path. The chain is `slots[i]` (the `Loaded` with the column's pos check), then `Column::sections` (`Box<[Section]>`), then the section's `Arc<SectionBlocks>`, then the palette and data. The bench's direct path indexes one flat `Vec<Section>`. The cells are random over 64 columns, so a per-caller column cache does not help this bench, and a batch API cannot remove dependent loads either.

## Part 2 result (done)

- **`WorldMap::reader()`** (`crates/world/src/map.rs`): a read cursor (`BlockReader`) that keeps the last section looked up (loaded or not) under a sentinel key, so a run of reads in one section costs one lookup. Same answers as `get_block` (checked in the `world_map` proptest on a walk across sections, unloaded columns and the vertical bounds).
- **Bench** `world` `map_walk` (new binary): a 16³ box at (8, 40, 8) spanning 8 sections, YZX order. In the `map` binary these cases changed the code generation of the unchanged `get_block` (`map_get_4096` ≈ 33 µs instead of ≈ 24 µs, VM), so they live in their own binary.
- **Numbers** (cloud VM, 4 vCPU Xeon 2.3 GHz, 3 runs each, VM numbers):

| Case (4,096 reads) | Section direct | `get_block` | `reader().get` |
| --- | --- | --- | --- |
| Random cells over 64 columns | 8.2–8.5 µs | 22.7–25.0 µs (2.7–3.0×) | not a use case (≈ 42 µs: a miss on almost every read) |
| Coherent 16³ walk, 8 sections | 7.2–7.9 µs | 19.2–20.6 µs (2.6–2.7×) | 11.4–12.1 µs (**1.5–1.6×**) |
| `set` random | 74–80 µs | `set_block` 155–166 µs (2.0–2.1×) | — |

- Random-cell `get_block` stays at ≈ 2.8× (memory, see above); option (b), a flat section table, was not tried: it changes the map storage for a case no hot caller has. Callers with runs of nearby reads should use the cursor (follow-up: `sim` `MapBlocks` takes `&self`, so it would need a `Cell`; the light and edit paths read a few cells per edit and gain nothing).

## Options for part 2 (considered)

- (a) **Cursor API for real callers** (`WorldMap::reader()` keeping the last column and section): helps coherent access (mesh gather, light, physics), not random cells. Add a coherent bench case (for example a 16³ walk) and measure there. It does not move the random-cell ratio.
- (b) **Flat section table** in `WorldMap`: `Box<[SectionRef]>` indexed by `slot * section_count + s` beside the slots. This removes the `Column::sections` hop for random cells but changes the map storage, and every `insert_column` / `remove_column` and copy-on-write `set` must keep the table in sync.
- If neither reaches 2× for random cells, record the best result and ask the owner to accept the deviation (the owner already kept the target with "optimize later where possible", 2026-11-22).

## Part 1 result (cloud part done)

- `crates/client/examples/screenshot.rs`: `OPTIONS=1` (with `FRAMES=N`) starts from the Default profile and turns each terrain-renderer option off on its own (smooth lighting, AO, both, translucent water, texture filtering) and all together; two interleaved rounds; prints a Markdown table of CPU (prepare + record) and GPU timestamp medians. The example now applies the Default profile's options and records the translucent layer too, so its frames match the game's terrain passes.
- Table (lavapipe, VM) in `docs/process/performance-budgets.md` ("T1-52 graphics option costs"). Smooth lighting and AO off together: −30…−33 % GPU; either alone: no saving (they share the light gather). Translucent water and texture filtering: within noise on a software rasterizer.
- Cost label changed: ambient occlusion Low → Medium (`crates/client/src/menu.rs`). Others unchanged.
- Not measured (app-level, not in this example): clouds, weather, pack shadows, far LOD, budgets, resolution scale.
- **Owner check:** on the laptop, `FRAMES=300 OPTIONS=1 ADAPTER_NAME=<gpu> cargo run --release -p client --example screenshot -- 12`, paste the table into performance-budgets and adjust labels if the GPU disagrees.

## Exit checks

- Part 1: the option table (lavapipe, VM) in `performance-budgets.md` (**done**); laptop run as an owner check (open).
- Part 2: `world_map` bench before / after (3 runs each, VM marked), `world` tests pass, the performance-budgets row updated. **Done** (see "Part 2 result").
