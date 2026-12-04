# T1-39: LOD drawn over by ready terrain behind it

## What was done

- **Cause.** The far LOD pass has its own reversed-depth buffer. The terrain pass loaded the LOD's color but cleared its own depth to 1.0. So ready terrain behind a nearer LOD tile, standing in for a column that is not ready yet, passed its depth test and was drawn over the LOD.
- **Fix: depth hand-over.** After the far pass, a depth-only full-screen triangle (`fs_handover`) reads the far depth. It converts the depth to view distance and then to the terrain's projection, and writes it with `frag_depth` into the terrain's depth buffer (`LodRenderer::write_terrain_depth`). The world pass then loads that depth instead of clearing it.
  - Over ready columns (the ready mask discards the LOD) and beyond the terrain's far plane, the value is 1.0, the old clear value. So nothing else changes.
- **Reference math in Rust:** `render::far::lod_view_distance` and `terrain_depth`. The test `depth_hand_over_matches_the_projections` checks both against the actual projection matrices at 1–511 blocks, and checks the cleared and beyond-reach cases. The WGSL uses the same formulas.
- **Files:**
  - `crates/render/src/far.rs`: shader, pipeline, planes in the uniform, the far depth texture kept and bindable;
  - `crates/client/src/view.rs`: `set_planes`, `write_far_depth`;
  - `crates/client/src/app.rs`: hand-over, then the world pass's depth `Load`;
  - `docs/architecture/lod.md`;
  - the task file.
- **Checks** (cloud VM, release):
  - `render` far tests: 3 passed, including the WGSL validation with the new entry points;
  - `RUSTFLAGS="-D warnings" cargo clippy -p client -p render --all-targets` is clean.
- **Not measured:** no GPU on the VM. The extra pass costs one full-screen depth write per frame while the far view is on; the laptop check should read its frame cost.

## What went wrong

The first edit of the queue row split the table cells on `" | "`, which fails on empty cells. It was redone by splitting on `|`.

## Issues encountered

- **Laptop look check (owner):**
  - the fix itself;
  - no LOD showing through the terrain at the ready-mask borders;
  - the frame cost of the extra pass.
- With a post-processing pass (`has_post`), the depth the post pass reads now contains the LOD where no terrain was drawn. Before, that depth was 1.0 (sky). This probably helps depth-based effects, but it is worth a look.
- Version 2 shader packs (render graphs) are unchanged. They draw the LOD behind the scene through `render_behind`, so the same problem there needs a hook in the graph.
- There is no automated GPU test of the picture. The cloud VM has no adapter, so the shader math is covered by the Rust reference and naga validation only.
