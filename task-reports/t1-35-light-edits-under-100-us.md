# T1-35 report: light edits ≤ 100 µs p95

## What was done

- `crates/light/src/window.rs`:
  - `mark` now also records, per section, the local indices of the cells in the BFS queues (capped at 2,048 per section) and a list of dirty sections.
  - `export` writes only those cells, both channels, into the stored section in place, then `Nibbles::compact`s it, so the stored form equals what `Nibbles::from_levels` gives. Sections with 2,048 or more changed cells, or with no stored light, are packed whole as before.
  - `export_full` (test only) keeps the old full repack as the reference.
  - New unit test `cell_export_equals_full_repack`.
- `crates/light/src/world_light.rs`: `WorldLight::section_mut` (crate-private), which records the section as changed and bumps its column version, like `insert`.
- Docs: `docs/architecture/lighting.md` (persistent light window), `docs/process/performance-budgets.md`, task file `tasks/stage-1/T1-35-light-edits-under-100-us.md`, `tasks/README.md` row.
- **Measured** (cloud VM, 4 vCPU, release; VM numbers; `light` bench `world_light`, seed 7; 1 run before, 2 after), window mode:
  - torch place: p50 99 → 43–49 µs, p95 165 → 71–83 µs;
  - torch restore: p50 89 → 43–46 µs, p95 147 → 71 µs;
  - stone on the surface: p50 13–14 → 2 µs, p95 36–50 → 2–4 µs;
  - roof over a 60-block shaft: place p95 205 → 112–134 µs, remove p95 128 → 50 µs.
  - The snapshot path is unchanged (torch p95 293–338 µs, VM noise between runs).
- **Checks:** `cargo fmt --all`; `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`; `cargo test -p light --release` (all green).

## What went wrong

- The first version of `export` held a mutable borrow of the per-section cell list while calling `self.pack`; fixed by taking the list out of the vector and putting it back.

## Issues encountered

- Torch edits now meet the ≤ 100 µs p95 target on the VM. The roof over a 60-block shaft is still 112–134 µs p95: its sky decrease changes thousands of cells. It was never part of the "non-sky edits" target, but could be lowered by writing whole rows instead of single nibbles.
- Edits outside the window's inner 3 × 3 columns still take the snapshot path (≈ 0.3 ms p95).
- Not checked on bare metal; all numbers are from the cloud VM.
