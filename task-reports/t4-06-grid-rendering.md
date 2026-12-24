# T4-06: Grid rendering (cloud part)

## What was done

- `mesh::grid::mesh_sections`: the normal mesher over a grid's sections in local space.
- `render::grids::GridRenderer`: upload, move, remove; instanced quads with a model matrix per mesh chunk relative to the camera's block; block textures shared with the terrain; per-grid block light, sky light and tints.
- The quad decoding moved to `terrain/quad-decode.wgsl`, shared by the terrain and grid shaders.
- Tests: a model matrix unit test; an offscreen test on software Vulkan (a 48-block grid a million blocks from the origin spans the view with no seam at the chunk boundary, turns with its rotation, darkens without light, disappears when removed). `REQUIRE_GPU=1 cargo test --release -p render -p mesh`: 120 passed; clippy with `-D warnings` clean.

## What went wrong

Moving the quad decoding broke the second shader composition (hook version 2), which includes the terrain source separately; the existing tests caught it.

## Issues encountered

- **Not measured: 50 grids of 1,000 blocks on the laptop, and the owner's look at seams and jitter.**
- The client does not draw grids yet: it has none until they are replicated (T4-05).
- Not done: interpolated poses (with T4-05), per-cell block light inside a grid, shadows, pack hooks, culling, a render-graph pass, far grids as one mesh.
- A separate small pipeline was written instead of adding a model matrix to the terrain pipeline, so the terrain's frame cost is unchanged.
