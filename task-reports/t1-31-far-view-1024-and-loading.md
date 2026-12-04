# T1-31 report: far view to 1024 chunks, LOD under shader packs, frame cap, faster initial light

## What was done

- **LOD under version 2 shader packs** (`render/src/far.rs`, `render/src/graph/exec.rs`, `client/src/view.rs`): a second LOD pipeline (`fs_behind`) reads the graph's scene depth and discards where the scene drew; `WorldView::render_graph` draws it after the graph. Checked with screenshots under `xvfb-run` and lavapipe: built-in look, `warm-glow` (v1), `sunlit-deferred` and `sunlit-shadows` (v2) all show the LOD at 1024 chunks.
- **Far view slider to 1024** (`menu.rs`), with a label when it does not reach past the render distance; LOD near plane `(far · 0.4).max(2)` (`view.rs`).
- **Render distance slider to 32**, presets removed from the screen (`menu.rs`, `settings.rs`), light indirection 80 × 32 × 80 (`light_atlas.rs`, `terrain-common.wgsl`, `renderer.rs`), `MAX_RENDER_DISTANCE = 32` (`profiles.rs`), quad capacity 12 M (`view.rs`).
- **Frame cap** (`app.rs`): `wait_until` (sleep, then yield for 0.5 ms) instead of `ControlFlow::WaitUntil`.
- **Initial light shortcut** (`light/src/world_light.rs`, `world/src/section.rs`): `buried` sections. Test `buried_shortcut_matches_full_relight_at_full_height` (seeds 5 and 7, full height) next to the existing `shortcuts_match_full_relight`.
- **Loader** `max_in_flight` 32 → 96 (`loading.rs`).
- Examples: `client/examples/load_rate.rs`, `light/examples/initial_light.rs`, `worldgen/examples/stage_cost.rs`.
- Docs: `lod.md`, `meshing-and-rendering.md`, `client-menu-and-updater.md`, `performance-budgets.md`.

Numbers (cloud VM, 4 vCPU Xeon, release, 1 run each; VM numbers):

- `initial_light`, 169 columns, seed 7: classic p50 7.68 → 3.76 ms, classic_plus 6.92 → 2.92 ms per column.
- `load_rate`, 3 threads per pool: 16 chunks 4.1 → 3.1 s, 24 chunks 8.1 → 5.1 s for the whole radius; 32 chunks 11.1 s.
- `load_rate` flight at 24 chunks, ×1 (21.8 blocks/s) and ×4 (60.3 blocks/s): within 12 chunks always ready, before and after.
- Generation per column (`stage_cost`, classic_plus): ≈ 0.8 ms on one thread (surface 0.17, caves 0.42, into_column 0.32 ms) — not the bottleneck.
- At 1024 chunks the far view holds 840 tiles around the spawn (128: 344).

`cargo fmt`, `cargo clippy --workspace --all-targets` with `-D warnings`, `cargo test --workspace --release`.

## What went wrong

- The first `fs_behind` called the `fs` entry point; WGSL does not allow calling an entry point (pipeline creation failed at run time, the naga parse test did not catch it). Both now call a plain `shade` function.
- I could not reproduce "no LOD" with the built-in look: the LOD was there, hidden by hills from the ground. It took screenshots with the camera raised (a temporary hack, removed) and then the example shader packs to find the real case.
- Raising the server's `MAX_STREAMS` (32 → 128) and `MAX_PENDING` (128 → 512) did not speed up loading; both were reverted. The loader's jobs in flight did.
- The debug `target` filled the session's disk (49 GB) during the workspace tests; the tests were run again in release.

## Issues encountered

- 128 chunks of full data was asked for; it was not done (≈ 68,000 columns; memory, meshing and light bricks). The slider stops at 32 and the LOD covers the rest. This needs the owner's acceptance.
- The VM keeps up in flight at 24 chunks, so the owner's "slow loading" may have been the old initial light, or the PC; re-check on the PC with this build.
- The LOD drawn after a v2 pack is not tone-mapped or jittered by the pack, so its colors can differ slightly from the pack's picture.
- 32 chunks is not measured on the laptop or the PC (quad need 7.2 M extrapolated).
