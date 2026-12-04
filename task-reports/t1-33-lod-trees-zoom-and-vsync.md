# T1-33 report: trees in the far LOD, zoom, LOD colors, vsync at 30 FPS

## What was done

- **Vsync at 30 FPS** (`crates/client/src/app.rs`): vsync now presents with Mailbox where the surface offers it, and the frame cap becomes the monitor's refresh rate (`present_mode`, `vsync_cap`). Before, `AutoVsync` picked FIFO. On the switchable-graphics laptop, FIFO goes through the integrated GPU, and it paced the GTX 1660 Ti at about 33 ms, the same pacing T1-25 recorded.
- **Trees in the LOD:**
  - `crates/worldgen/src/stages.rs`: `trees_in_column`, `TreeSpot`, `CROWN_RADIUS`. `TreePlacer` now goes through `trees_in_column`, with the same random draws in the same order.
  - `crates/worldgen/src/pipeline.rs`: `GenContext::top_of`.
  - `crates/server/src/lod.rs`: the canopy overlay (`overlay_canopy` for levels 1–3, `statistical_canopy` for levels 4–5).
- **Zoom:**
  - `crates/lod/src/tiles.rs`: `ViewCone`, `refine_in_view`.
  - `crates/client/src/far.rs`: the cone input, and retiring tiles kept until covered.
  - `crates/client/src/session.rs`: `set_lod_zoom`.
  - `crates/client/src/app.rs`: Alt, wheel, easing, FOV and mouse sensitivity.
- **LOD colors:**
  - `crates/client/src/textures.rs`: `lod_colors` replaces `top_colors`.
  - `lod::mesh_tile` takes `[top, side]` colors.
- **Docs and tasks:**
  - `docs/architecture/lod.md`, `docs/architecture/client-menu-and-updater.md`;
  - the task file and the `tasks/README.md` row.
- **Tests:** all new tests pass in release.
  - New: `vsync_prefers_mailbox_and_caps_at_the_refresh_rate`, `the_zoom_narrows_the_view_eases_and_refines_the_lod`, `forests_show_their_canopy_at_every_level`, `a_zoom_refines_the_tiles_ahead_only`, `a_zoom_keeps_coarse_tiles_until_the_fine_ones_arrive`, `lod_colors_average_in_linear_light`.
  - Existing: the worldgen tests (trees unchanged) and the `server`, `client` and `lod` tests also pass.
- **Measured** (cloud VM, 4 vCPU, release, 1 run; VM numbers): tile encoding with canopy takes 0.8–2.0 ms per tile. Level 3 is the most expensive, at 2.0 ms.

## What went wrong

- `cargo test` over four crates went past the 10-minute tool timeout. It was rerun in the background.
- A clippy run started in the middle of the `mesh_tile` signature change and reported a type mismatch in `far.rs`. That run was stale; a fresh run passes.

## Issues encountered

- **Not checked on real hardware.** Neither the 30 FPS fix nor the zoom has been checked on the owner's laptop (there is no GPU in the cloud VM). On a surface without Mailbox, vsync still uses FIFO; turning vsync off with the frame cap at 60 is then the workaround.
- **Edits and buildings are not in the LOD.** Only generated trees are; tiles come from the generator. Reflecting the real world needs the server-side LOD pyramid described in `lod.md`.
- **No texture sampling in the LOD shader.** The LOD has one color per sample (top and side). The multi-level form of a texture is its mip chain; sampling it in the far pass is a follow-up that needs a real-GPU check.
- **Canopy thresholds are a visual choice.** The thresholds (50 / 35 / 20 %) were chosen for looks, not measured against screenshots.
- **Owner questions** (answered in chat):
  - Splitting work between the discrete and the integrated GPU is not worth it. wgpu has no multi-adapter support, the GPUs share no memory, and every frame would need a copy over PCIe.
  - Light and meshing:
    - meshing is already greedy and on workers;
    - the remaining main-thread costs are gathering the 3×3 neighborhood (copies of the sections) and the light BFS over sections that are all air or all solid;
    - more worker threads help on 8+ core machines.
