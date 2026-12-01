# T1-22 (part 2a): sun shadows with cascades and TAA jitter

## What was done

The owner asked on 2026-11-30 for shadows, translucent blocks and TAA. The engine has no translucent geometry yet: water and glass are meshed and drawn with the opaque blocks. So translucency needs the mesher to separate them first, and it is split off into part 2b. This part does shadows and TAA.

**`render::graph` (validation):**

- `[shadow]` checks:
  - `resolution` is 512, 1024, 2048 or 4096;
  - `cascades` is 1–4;
  - `distance` is 16–512 blocks (default 128);
  - `color` is refused as not implemented.

  The maps count towards the target memory.
- The `shadow` stage is supported: at most one pass, depth only, and it needs `[shadow]`.
- `shadowtex0` may be read after the shadow stage.
- A new manifest flag `jitter` exists. `ValidGraph` carries `shadow` and `jitter`.

**`render::terrain`:**

- `TerrainRenderer::shadow_pipeline`: the engine's vertex pulling through the pack's `pack_vertex` or the built-in one. It is depth only, with a slope-scaled bias and no culling.
- `prepare_shadows`: per cascade, a camera uniform and bindings (rebuilt when the textures change), culling against the light's box, and only the faces turned to the sun.
- `render_shadow`, `shadow_quads`, and `set_view_proj` (the jittered projection).
- `camera::orthographic`.
- `hooks`:
  - `PackFrame` gains `shadow[4]`, `shadow_splits`, `shadow_info` and `jitter`;
  - `ReadKind::Shadow` reads a `texture_depth_2d_array` with `pack_shadow_sampler`;
  - `pack_shadow(world, normal)`: cascade by distance, normal offset, 4-tap filtering;
  - `compose_shadow`.

**`render::graph::exec`:**

- `fit_cascades`:
  - the slices split between logarithmic and uniform;
  - each is covered by an orthographic box around its bounding sphere, reaching 192 blocks towards the sun for casters;
  - the box moves in whole texels.
- `jitter_pixels`: Halton (2, 3), 8 frames.
- The shadow maps are one `Depth32Float` array.
- `GraphRenderer::render` draws the cascades first, applies the jitter to the geometry passes, and binds `shadowtex0` and the comparison sampler.
- It now takes `&mut TerrainRenderer`; the client's `WorldView::render_graph` was updated.

**Example pack `docs/examples/shaderpacks/sunlit-shadows`:**

- the sunlit-deferred G-buffer;
- lighting with `pack_shadow`;
- a TAA composite into a `history` target: reprojection with the unjittered previous matrix, a clamp to the 3×3 neighborhood, and the history weight as an option;
- tone mapping from the TAA result.

**Docs:**

- `render-graph.md`: "Implementation (T1-22 part 2a)" and the status;
- `docs/modding/packs.md`;
- the task file.

**Tests** (cloud VM, software Vulkan, reference scene 320×180):

- `shadows_and_taa_pack_has_its_own_golden_images`: 7 cameras, 4 frames each on a fresh graph, paths B, Bi and C (golden images written on Bi).
- `shadows_darken_the_scene`: the first cascade draws casters. On the overview, 644 of 57,600 pixels (1.1%) are darker than the same pack without shadows, and none is lighter.
- `the_taa_jitter_moves_the_geometry_between_frames`: two jittered frames of a still camera differ; without `jitter` they are equal.
- Unit tests:
  - shadow validation (accepted and refused manifests);
  - `fit_cascades`: points of each slice land inside its map and depth range, casters 150 blocks towards the sun are inside the depth range, and a small camera move shifts the map by whole texels;
  - the jitter sequence: under half a pixel, about centered, period 8;
  - `orthographic`;
  - shader composition of `pack_shadow` and of the shadow pass on all three paths.
- The existing golden images (hook version 1, built-in Default graph, `sunlit-deferred`) are unchanged.
- `cargo fmt --all`; clippy with `-D warnings` on the workspace and on `-p client --no-default-features`; `cargo test --workspace`.

## What went wrong

- The workspace glam has no `look_to_rh` / `orthographic_rh`. The render crate keeps its own camera helpers, so `orthographic` was added there.
- The first threshold of the shadow test (more than 1% of pixels darker) left almost no margin over the measured 1.1%. It was lowered to 0.5%, with the measured value in a comment.

## Issues encountered

- **Translucent geometry (part 2b):** the mesher must put water, glass and leaves-with-alpha in their own quad range per batch, drawn after the opaque pass with blending and sorted back to front by batch. Then the built-in forward path can draw see-through water, and `gbuffer_translucent` and `depth1` can follow.
- **Not measured on the laptop:**
  - the frame budget with the shadow pass on Vega 10 and GTX 1660 Ti;
  - CPU command recording ≤ 1 ms p95.

  The shadow pass adds up to 4 draw lists per frame (about half the faces of the batches inside each cascade's box). The reference scene is too small to say anything about cost.
- Shadows are cast only by voxel quads. Model instances and entity boxes cast none, and entity boxes are still not drawn through a graph.
- The client's sun is fixed (no day cycle yet), so shadows do not move with time.
- The TAA example softens the picture, as TAA does; its history weight is an option.
