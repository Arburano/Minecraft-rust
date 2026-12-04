# T1-37 report: longest main-thread job submission

## What was done

- `crates/client/src/loading.rs`:
  - `LoadCost::longest_by_kind` records the longest submission per kind: source, generate, light, mesh.
  - Light jobs: the main thread only clones the 3 × 3 columns (shared section pointers). The worker builds the private `WorldMap` from them.
- `crates/client/examples/load_rate.rs` prints the longest submission per kind and the longest `Session::update`.
- Docs: `docs/process/performance-budgets.md` (loader main-thread row), task file `tasks/stage-1/T1-37-main-thread-job-submission.md`, `tasks/README.md` row.
- **Diagnosis** (temporary timing prints, removed): of a light submission, `WorldMap::new` took 0.04–0.36 ms and spiked to 3.6 and 5.8 ms; the column clones took about 10 µs, with one spike of 4.0 ms; `pool.submit` spiked to 0.6–0.9 ms. Mesh submissions were 0.07–2.4 ms at worst.
- **Measured** (cloud VM, 4 vCPU, release; VM numbers; `load_rate 16 3`; 1 run before, 3 after):
  - main-thread submission in total: 130.4 → 39.2–40.4 ms over ≈ 180 updates;
  - longest single submission: 3.3–5.8 ms (light) → 1.5–3.0 ms (light, source or mesh, varying by run);
  - all 1,089 columns ready after 3.1 s before and after.
- **Checks:** `cargo fmt --all`; `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`; `cargo test -p client --release` (green).

## What went wrong

None.

## Issues encountered

- The ≤ 1 ms per submission target is not met on the VM: 1.5–3.0 ms spikes remain. They fall on calls that normally take microseconds (a 3 µs source call once took 3.0 ms), so they look like the main thread being descheduled: the VM has 4 vCPUs and 8 worker threads. This needs a laptop run of `load_rate 16 3`; status `needs-owner`.
- `WorldMap::new` allocates the full 64 × 64 slot table even for a 3 × 3 private map. A smaller grid for private maps would also make the light job itself cheaper; not done (it is off the main thread now).
