# T1-34 report: persistent light window, fast initial light, cheaper loading

## What was done

- **Fast initial light** (`crates/light`):
  - `src/column.rs` (new): `light_run` lights a run of sections in one tall box over the 3 × 3 columns around them. The grids are thread-local and reused.
  - `src/world_light.rs`: `light_column` now groups the sections that need a BFS into runs, merging gaps of up to 3 sections. It adds the open-sky shortcut and `emitters_around`, and reports `ColumnLightStats::boxes`.
  - `src/neighborhood.rs`: the BFS (`relight_channel`, `propagate_*`, `neighbors`) is generic over the row width, so the snapshot, the box and the window share it.
- **Persistent light window** (ADR-0020):
  - `src/window.rs` (new): `LightWindow`.
  - `WorldLight` gains per-column versions (`column_version`).
  - `LightUpdates` recenters, warms (3 columns per call) and uses the window; `without_window()` keeps the snapshot path as the reference.
  - New test `window_edits_equal_fresh_lighting_and_the_snapshot_path`.
- **No copies for mesh jobs** (`crates/world/src/section.rs`): `Section.blocks` is an `Arc<SectionBlocks>` with copy on write. The shared all-air representation is a static. `set` of the same state is a no-op that does not unshare.
- **Threads:** `server::lod::worker_threads` scales the LOD workers with the generation workers, at minimum priority. Test `lod_workers_grow_with_the_generation_workers`. The generation and mesh pools already scaled with the core count (T1-26).
- **Disk cache of generated columns** (`crates/server/src/game.rs`): every generated column is saved in its tick, in one batch per tick. Test `generated_columns_are_cached_on_disk`.
- **Diagnostics:** `client` example `load_rate` prints the main-thread job submission time.
- **Docs:**
  - ADR-0020 and the ADR index;
  - `lighting.md`, `world-storage.md` and `performance-budgets.md`;
  - the task file and the `tasks/README.md` row.
- **Measured** (cloud VM, 4 vCPU, release; VM numbers):
  - `light` bench `world_light`, seed 7, 2 runs:
    - Snapshot path:
      - torch: p50 330–331 µs, p95 364–370 µs;
      - stone on the surface: p50 375–376 µs, p95 685–691 µs;
      - roof over a 60-block shaft: p50 12.1 ms, p95 14.2–14.7 ms.
    - Window (all 865 timed and warm-up edits went through it):
      - torch: p50 108–168 µs, p95 185–223 µs;
      - stone: p50 11–18 µs, p95 29–50 µs;
      - roof over a shaft: p50 122–211 µs, p95 195–347 µs.
    - The two runs differ by up to 1.6× on the window path: VM noise.
  - Initial light (`initial_light` example, 169 columns; 1 run before, 2 after), p50:
    - classic: 4.94 → 1.28–2.02 ms, with computed sections per column 4.8 → 3.2;
    - classic_plus: 2.87 → 1.28–1.77 ms, with computed sections per column 3.8 → 2.6.
  - `load_rate 16 3` (1 run each):
    - main-thread job submission: 302.9 → 130.6 ms over 179 updates;
    - all 1089 columns ready: 3.1 s vs 3.2 s, so no change.
- **Checks:**
  - `cargo fmt --all`;
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`;
  - `cargo test --workspace --release`.

## What went wrong

- Moving `Section` to an `Arc` changed its size: `storage_bytes` for a single-state section went from 56 to 80 bytes. The storage-size tests and `section_struct_is_56_bytes` failed. The tests were updated, the latter replaced by `section_is_a_pointer_and_its_data_is_shared`, and the size table in `world-storage.md` corrected. The extra 24 bytes per section are the `Arc` header and pointer.
- The first window design had a ring of frozen cells around the inner area. A mutation (the ring's sky frozen at 0) was not detected by the test. Working it through showed the ring is never read under the inner-only rule, so it was removed.
- A second mutation, skipping the revert of pending edits when a column is loaded, was not detected either. The test's first edit was a torch: an increase, which the window gets right even against stale properties. The first edit is now stone over open sky, a decrease, and the mutation fails the test.
- The benchmark first did not compile: the edit closure held a mutable borrow of `LightUpdates` across the warm-up calls. It now takes `LightUpdates` as a parameter.
- A combined `cargo test` went past the 10-minute tool timeout; it was rerun in the background.

## Issues encountered

- The torch edit through the window is about 110–170 µs p50 on the VM. That is under the old snapshot cost but above the T1-16 target of ≤ 100 µs. The rest is mostly the repack of the touched sections into `Nibbles`. Packing lazily, or keeping the window's sections as the source of truth, is a follow-up.
- The request's "persistent per-region grids" was decided as a window around edits, not dense grids for whole regions: those would take about 700 MB at 16 chunks (ADR-0020, Context).
- "More background threads on 8+ cores": the job pools already scale as `(cores − 2) / 2` each, based on the T1-26 measurements. Only the LOD workers were fixed at 2 and now scale.
- The longest single main-thread job submission in `load_rate` is still about 5 ms. Its cause was not investigated.
- Not checked on bare metal; all numbers are from the cloud VM.
