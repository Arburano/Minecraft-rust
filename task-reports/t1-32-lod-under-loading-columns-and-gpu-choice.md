# T1-32 report: LOD under loading columns, frame-rate-independent loading, GPU choice

## What was done

- `lod/src/tiles.rs`: level 1 rings start at the player. The coverage test now probes the full-data area too.
- `render/src/far.rs`: ready mask (`READY_MASK`, `LodRenderer::set_ready`, discard in `shade`), reversed depth. Test `the_shader_uses_the_mask_size`.
- `client/src/view.rs`: reversed LOD projection; `update_ready_mask` counts mesh chunks per mesh column and marks columns whose all 12 levels are ready, when meshes changed or the player's column changed.
- `client/src/loading.rs`: `budget_scale` and its test; budgets scale per tick.
- `render/src/selection.rs`: new order, `SelectedDevice::candidates` / `no_surface`, test for the laptop case. `client/src/app.rs` / `menu.rs`: GPU list, reasons for unused GPUs.
- `client/examples/load_rate.rs`: `FPS`.
- Docs: `lod.md`, `meshing-and-rendering.md`, `client-menu-and-updater.md`.

Numbers (cloud VM, 4 vCPU Xeon, release; VM numbers): `load_rate 24 3` at 30 FPS 12.1 → 6.1 s, at 60 FPS 5.1 s unchanged (2 runs after). Flight at 30 FPS ×4: nothing within 12 chunks ever not ready.

Checks: screenshots under xvfb + lavapipe, built-in look and `sunlit-shadows`; `cargo fmt`, `cargo clippy --workspace --all-targets` with `-D warnings`, `cargo test --workspace --release`.

## What went wrong

- The olive LOD grass looked like a color bug. It is the built-in fallback texture: one side-style image for every face of `grass_block`, whose average is olive. With the player's own textures the top is the tinted grass top.
- The repository the owner pointed to (Horizon) is a Rust rewrite of the original game with vanilla parity tests. Under `docs/legal.md` rule 1 nothing was taken from it; the fixes here are general techniques.

## Issues encountered

- Not checked on the laptop: the GPU choice, and the LOD-to-terrain change while flying.
- Painter's order limit: LOD of a not-ready column in front of ready terrain is covered by that terrain.
- "Loading terrain" still shows if the player outruns loading (it holds movement where columns are missing, also on the server); on the VM at 60 blocks/s it did not happen within 12 chunks.
