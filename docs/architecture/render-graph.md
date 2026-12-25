# Render graph and shader packs, hook version 2

**Status: accepted; parts 1, 2a and the translucent stage of 2b implemented** (part 2a: shadows and TAA jitter; T1-41: `gbuffer_translucent`, `depth1`) — [ADR-0015](../adr/0015-programmable-render-graph.md) (accepted 2026-11-27), task T1-22. See "Implementation (T1-22 part 1)" at the end for what runs today. Hook version 1 ([`../modding/packs.md`](../modding/packs.md), ADR-0014) keeps working. Crate: `render`. Related: [meshing-and-rendering.md](meshing-and-rendering.md), [ADR-0016](../adr/0016-geometry-agnostic-meshing.md) (render buckets).

## Frame

```text
 setup (once / on resize)
   │
 shadow ──────────────► shadowtex0..1 (+ shadowcolor0..1)
   │
 gbuffer_opaque ──────► colortex* (MRT) + depth0
   │   sky · terrain buckets · entities · block entities
   │
 deferred_0..N ───────► colortex* (full-screen or compute)
   │
 gbuffer_translucent ─► colortex* + depth1   (water, glass, ice, weather; reads depth0)
   │
 composite_0..N ──────► colortex* (ping-pong)
   │
 final ───────────────► swap chain ──► UI (engine, never touched by packs)
```

A stage the pack does not declare runs the engine's built-in passes. The engine's own High profile (built-in shadows, ambient occlusion) is expressed as a built-in graph of the same kind.

## What the engine keeps

| Engine | Pack |
| --- | --- |
| Quad decoding and vertex pulling (B/Bi/C), model instances, all buckets | Vertex hook: displacement and values for its fragment code |
| Frustum, face-direction and cave culling (boxes grown by `max_displacement`); shadow-caster culling from the light's frustum | — |
| Draw submission, bindings, barriers, target allocation and aliasing | Which targets exist, their formats and sizes; which passes read and write them |
| Uniforms (below), the light atlas, block textures, normal/specular textures from resource packs | Fragment hooks, full-screen and compute passes |
| GPU timestamps per stage, budget notice, safe mode | Options shown in the menu |

## `shaderpack.toml` (version 2)

```toml
name = "Example"
hook_version = 2
max_displacement = 0.5             # blocks; culling boxes grow by this

[targets]                          # up to 16
colortex0 = { format = "rgba16f" }                  # lit color
colortex1 = { format = "rgba8" }                    # albedo
colortex2 = { format = "rg16f" }                    # encoded normal
colortex3 = { format = "rgba8" }                    # roughness, metallic, emission, AO
colortex4 = { format = "rg16f", history = true }    # motion vectors + previous frame
colortex5 = { format = "rgba16f", scale = 0.5 }     # half-resolution clouds

[shadow]
resolution = 2048
cascades = 3
color = true                       # shadowcolor for tinted glass

[[pass]]                           # order inside a stage = file order
stage = "gbuffer_opaque"
file = "gbuffer_terrain.wgsl"      # pack_vertex + pack_fragment
buckets = ["voxel_quads", "model_instances"]
writes = ["colortex1", "colortex2", "colortex3", "colortex4"]

[[pass]]
stage = "deferred"
file = "lighting.wgsl"             # pack_fullscreen or pack_compute
reads = ["colortex1", "colortex2", "colortex3", "depth0", "shadowtex0"]
writes = ["colortex0"]

[[pass]]
stage = "composite"
file = "taa.wgsl"
reads = ["colortex0", "colortex4", "depth1"]
writes = ["colortex0"]

[[option]]                         # as in version 1, up to 32 in version 2
id = "wave_strength"
label = "Wave strength"
min = 0.0
max = 1.0
default = 0.5
```

The engine checks the graph at load: every read target is written earlier in the frame or has history, formats are on the allowed list (`rgba8`, `rgba16f`, `rg16f`, `r11g11b10f`, `r32f`, `rgba32f`), the total target memory fits the adapter's limits for the current resolution. Any error → the built-in look with a message naming the pass.

## Hooks

```wgsl
// geometry stages (shadow, gbuffer_opaque, gbuffer_translucent)
fn pack_vertex(v: PackVertex) -> PackVaryings
fn pack_fragment(f: PackFragment) -> PackTargets      // the targets this pass writes

// deferred and composite
fn pack_fullscreen(uv: vec2<f32>) -> PackTargets
// or a compute entry point with an engine-chosen workgroup size
fn pack_compute(pixel: vec2<u32>)

// setup
fn pack_setup(cell: vec3<u32>)                        // writes the pack's lookup textures
```

- `PackVertex`: world position, normal, tangent, UV, layer (texture), block id (from the manifest's `block_ids`), bucket, block and sky light, ambient occlusion corner value. Implemented: world, normal, layer, block id.
- `PackVaryings`: displaced world position (the engine projects it), plus up to 8 `vec4` values for the fragment hook.
- Version 1 hooks (`pack_surface`, `pack_light_curve`, `pack_fog`, `pack_post`) are still accepted in a version 2 pack and run where they did before.

## Uniforms (`PackFrame`, one block for every pass)

`view`, `proj`, `view_proj` and their inverses; the same for the previous frame; camera position and previous position; TAA jitter; viewport size; frame index; sun and moon direction; shadow matrices per cascade; time of day, world time, real time; weather (rain, thunder, strength); biome temperature and humidity at the camera; eye height above the ground and an "eye in water / lava" flag; render distance; fog start, end and color; sky color; pack options.

## Profiles and budgets

| Profile | Graph | Use |
| --- | --- | --- |
| Low | forward only, hook version 1 hooks | iGPUs, the stage 1 exit target (60 FPS at 12 chunks on Vega 10) |
| Default | full graph, pack or built-in | discrete GPUs |
| High | full graph + heavier built-in passes | later: mesh shaders and ray queries only after a separate ADR with measurements |

Budgets: the frame budget does not change (`performance-budgets.md`). The built-in Default graph must meet it on the GTX 1660 Ti; a pack's cost is the pack author's, but it is measured per stage and shown. Render distance never drops below 8 chunks because of a pack.

## Testing

- Graph validation and target allocation are pure functions, tested without a GPU.
- Screenshot tests on the reference scene ([T1-21](../../tasks/stage-1/T1-21-render-reference-scene.md)): the built-in graph must reproduce the hook version 1 image within a tolerance; a sample version 2 pack (waving leaves, shadows, simple water) has golden images on software Vulkan.
- Manual check on hardware with RenderDoc for any new stage.

## Iris-format packs

Not supported. A possible later adapter (open question 17) would read the public `shaders.properties` description and GLSL programs, translate GLSL to WGSL with naga, and map Iris program names onto the stages above. It is written from the public format description only, with no code from Iris or OptiFine (`docs/legal.md`).

## Implementation (T1-22 part 1)

**What runs:**

- **`render::graph`** (pure, unit-tested): the version 2 manifest, validation and target allocation.
  - Validation checks:
    - stage names and file paths;
    - reads after writes, with history and engine targets;
    - allowed formats, equal scales per pass, full size for geometry passes;
    - attachment, target, option and pass limits;
    - memory at the current resolution.
  - Every error names the pass (`stage/file`).
  - Targets are allocated as *versions* (each write starts one), so aliasing and ping-pong fall out of lifetimes: a chain of 6 composite passes over `colortex0` uses 2 textures.
  - History targets get two persistent textures that swap each frame.
- **`render::graph::exec::GraphRenderer`**:
  - builds the passes and records a frame: the pack's `gbuffer_opaque` passes (or the built-in forward pass into `colortex0`), then `deferred`, `composite`, and `final` (the pack's, or the built-in copy of `colortex0` to the screen);
  - sets the terrain's culling margin to `max_displacement`.
- **Geometry hooks** on paths B, Bi and C:
  - `pack_vertex(PackVertex) -> PackVaryings`: displaced world position plus 4 `vec4` values (the spec allows up to 8; 4 for now);
  - `pack_fragment(PackFragment) -> PackTargets`: one output per written target;
  - the version 1 hooks (`pack_surface`, `pack_light_curve`, `pack_fog`) are callable from them.
- **Full-screen passes:**
  - `pack_fullscreen(uv) -> PackTargets`;
  - read targets are bound by name (`colortexN` as `texture_2d<f32>` with `pack_sampler`, `depth0` as `texture_depth_2d`);
  - helpers `pack_pixel(uv)` and `pack_world_at(uv, depth)`.
- **`PackFrame`** (full-screen passes):
  - view-projection and its inverse, the previous frame's view-projection and camera;
  - viewport, frame index, time, fog, sky, sun direction;
  - 32 options.

  Geometry passes see `camera` and `pack_option(0..32)`.
- **Built-in graphs:** Low is the forward path (unchanged). Default (`BUILTIN_DEFAULT`) is the built-in opaque pass into an `rgba16f` `colortex0` plus the built-in final pass.
- **Client:**
  - a `hook_version = 2` pack is loaded with all its pass files and built for the window size (rebuilt on resize);
  - any error falls back to the built-in look with a notice, and the console names the pass.

**Measured** (software Vulkan, reference scene, 320×180):

- The built-in Default graph matches the forward golden images on B, Bi and C: at most 1 level of difference, 4–10 on path C as before.
- The example pack `sunlit-deferred` has its own golden images (`sunlit-deferred-<camera>.png`) and matches them on all three paths.
- Lifting all geometry by 0.5 blocks through `pack_vertex` changes 39% of the `chunk_border` image.

**Not yet (part 2):**

- shadow maps and cascades, `setup`, `gbuffer_translucent` (water and glass), `depth1`;
- TAA jitter;
- more than 4 varyings;
- block ids and tags in `PackVertex` (waving leaves need them);
- GPU timestamps per stage in the shader-pack menu, and the over-budget notice;
- entity boxes drawn through a graph (they are not drawn while a version 2 pack is active);
- laptop numbers for the frame budget.

## Engine setting switches (T1-53)

The Advanced graphics page has "Shadows", "Anti-aliasing", "Blur effects" and "Light rays". They apply to version 2 packs ([ADR-0021](../adr/0021-optional-pack-passes.md)); the built-in look has none of these effects. "Dynamic light" gets its switch with T1-54; until then it is always on.

- **`when = "<setting>"` on a `[[pass]]`** (`shadows`, `anti_aliasing`, `blur`, `light_rays`, `dynamic_light`): with the setting off the pass is left out of the graph (`GraphManifest::validate_with`), so it costs nothing and its targets may not be allocated. Refused at load, with a message naming the pass, whatever the settings:
  - `when` on a pass that is not `deferred` or `composite`;
  - a pass with `when` that writes a target it does not read;
  - a pass with `when` that writes a history target which a pass of another setting (or without `when`) reads: with the writer skipped, that reader would see an old frame.
- **`pack_frame.settings: u32`:** one bit per setting that is on, in the order above (1, 2, 4, 8, 16), so a pack can change its own code paths.
- **Shadows off:** no caster culling (`prepare_shadows`) and no casters drawn. `shadowtex0` stays bound with its declared size, cleared once to "no occluder", so `pack_shadow` returns 1 and a pack that samples the map itself also sees light everywhere. `shadow_info` is unchanged. The memory stays allocated; shrinking it is a later step.
- **Anti-aliasing off:** the jitter is zero, and the pack's passes with `when = "anti_aliasing"` are skipped. A pack that does not mark its TAA pass still runs it, without jitter.
- **A change of settings** builds a new `GraphRenderer` (`new_with`); history targets start again.
- **Weak PC:** all four off, with the pack kept.
- **Tests** (software Vulkan, `sunlit-shadows`): with shadows off no casters are drawn and the image equals the pack without the shadow lookup; with anti-aliasing off the frames of a still camera are equal; both have golden images.

## Implementation (T1-22 part 2a: shadows and TAA jitter)

**Shadows:**

- `[shadow]` is validated:
  - `resolution` is one of 512, 1024, 2048 or 4096;
  - `cascades` is 1–4;
  - `distance` is 16–512 blocks (default 128);
  - `color = true` (shadowcolor) is refused as not implemented yet.

  The maps count towards the target memory.
- A pack may declare one `shadow` pass. Its file's `pack_vertex` moves the casters, as in its G-buffer pass. It has no reads or writes. Without a shadow pass, the engine's own vertex pulling draws the casters.
- **Cascades (`fit_cascades`):**
  - The view up to `distance` is split between logarithmic and uniform slices.
  - Each slice is covered by an orthographic box towards the sun around its bounding sphere, reaching 192 blocks further towards the sun for casters.
  - The box moves in whole texels, so shadows do not shimmer (tested).
- **Drawing:**
  - `TerrainRenderer::prepare_shadows` culls the resident batches against each cascade's box and keeps only the faces turned to the sun.
  - Each cascade has its own camera uniform and draw list. The depth-only pipeline has a slope-scaled bias.
  - The maps are one `Depth32Float` 2D array, `shadowtex0`, one layer per cascade.
- **Reading:**
  - A full-screen pass that reads `shadowtex0` gets it as `texture_depth_2d_array`, with `pack_shadow_sampler` (a comparison sampler) bound right after its reads.
  - `pack_shadow(world, normal)` picks the cascade by distance from the camera, offsets the lookup along the normal by about one texel, and filters 4 taps. It returns 0 (shadow) … 1 (lit); 1 beyond the last cascade.
- **`PackFrame` gains:**
  - `shadow` (four cascade matrices);
  - `shadow_splits` (where each cascade ends);
  - `shadow_info` (count, map size, texel size of the first cascade);
  - `jitter`;
  - `settings` (T1-53).

**TAA jitter:** with `jitter = true`, the geometry passes draw with a Halton (2, 3) offset of under half a pixel, repeating every 8 frames. `pack_frame.jitter.xy` holds this frame's offset in NDC and `.zw` the last frame's. `view_proj` and `prev_view_proj` stay unjittered, for reprojection. A TAA pass is the pack's own: it is a composite pass that reads a `history` target.

**Example:** `docs/examples/shaderpacks/sunlit-shadows`:

- the sunlit-deferred pack with `pack_shadow` in its lighting;
- a TAA composite (reprojection with the previous matrix, a clamp to the 3×3 neighborhood, history weight as an option), in place on `colortex0` and marked `when = "anti_aliasing"`;
- tone mapping from `colortex0`.

**Tests** (software Vulkan, reference scene, 320×180):

- golden images of the example after 4 frames per camera, on B, Bi and C;
- the cascades draw casters, and shadows darken about 1.1% of the overview picture and brighten nothing;
- jittered frames of a still camera differ, and unjittered ones are equal;
- the hook version 1 and part 1 golden images are unchanged;
- unit tests for validation, cascade fitting, the jitter sequence and shader composition.

**Not yet (part 2b and later):** see the T1-41 section below for what part 2b has added.

## Implementation (T1-41, part 2b: the translucent stage)

**Geometry:** blocks with `render_layer = "translucent"` (water) are split from the opaque quads after meshing (`MeshChunkQuads::split_translucent`) into 6 translucent ranges per batch. The renderer draws them in a second list, batches back to front. Glass and leaves stay `cutout`, drawn with the opaque blocks.

**Without a `gbuffer_translucent` pass:**

- the built-in opaque pass (and the built-in Default graph) draws the translucent layer right after the opaque one, alpha-blended, depth-tested, without depth writes;
- a pack with its own `gbuffer_opaque` pass draws it through that opaque pipeline, as before the split.

**`gbuffer_translucent` passes:**

- They run after the deferred passes and before the composite ones, and draw only the translucent layer (`buckets = ["voxel_quads"]`), with the pack's `pack_vertex` / `pack_fragment`.
- They *blend* onto their targets: the colors are loaded, not cleared, and mixed with alpha blending (`src_alpha`, `1 - src_alpha`). So every target a translucent pass writes must already have been written earlier in the frame (by the pack, or `colortex0` by the built-in opaque pass). A target with `history = true` cannot be blended onto.
- The pass keeps drawing into the same version of the target: the allocation gives it the same texture as the pass that wrote it before.
- The depth test uses the opaque depth (`depth0`); depth writes are off. A translucent pass samples no targets (`reads` must be empty).
- When a pack has a translucent pass, the opaque pass (built-in or the pack's) no longer draws the translucent layer.

**`depth1`:** readable by passes after the translucent stage (composite and final). Since translucent passes do not write depth, it is the same texture as `depth0` in this engine version. Reading `depth1` earlier is refused.

**Tests:**

- unit tests: the translucent pass draws into the slot the deferred pass wrote, a post-only pack blends onto the built-in `colortex0`, `depth1` is refused before the translucent stage, blending onto an unwritten or history target is refused;
- `a_translucent_pass_draws_the_water` (software Vulkan, reference scene, 320×180, `overview`): an opaque red translucent pass covers 884 of 57,600 pixels; an invisible one removes the built-in water (1.53% of pixels change); away from the water both pictures are equal.

**GPU timestamps per stage:**

- Device selection turns `TIMESTAMP_QUERY` on whenever the adapter has it (`render::selection::OPTIONAL_FEATURES`).
- `GraphRenderer::enable_timestamps` adds a begin and end timestamp to every render pass of the frame (at most 48 passes); `after_submit` starts a non-blocking readback; `stage_times` gives the milliseconds per stage of the last measured frame, summed over the stage's passes (`render::graph::timing`). A frame is measured only while no readback is pending.
- The client shows them in the F3 overlay (`GPU ms: shadow … · gbuffer_opaque … · final …`) while a version 2 pack is active. Not yet in the shader-pack menu, and no over-budget notice.
- Test `stages_are_timed_on_the_gpu` (software Vulkan, `sunlit-shadows`, `overview`, 320×180, one run): shadow 8.7, gbuffer_opaque 0.76, deferred 0.78, composite 1.8, final 0.49 ms. Software rasterization numbers, not a budget measurement.

**Still not yet:**

- `setup`: the manifest cannot declare lookup textures yet (question for the owner in T1-41);
- colored shadows;
- shadows cast by entities, motion vectors, moving grids and the block outline through a graph;
- laptop numbers for the frame budget and the CPU recording time with the shadow pass.

## Implementation (T1-22 part 2b: the budget notice and block ids)

**Over-budget notice:** `render::graph::timing::BudgetWatch` takes the summed stage time of every measured frame. It reports over budget after 120 measured frames in a row above 16.7 ms (`GPU_BUDGET_MS`) and stops after 60 in a row within it (`GraphRenderer::over_budget`). The client shows one notice per applied pack, and the shader-pack tab (Settings over the game) shows the time per stage, the total, the warning and a button for the built-in look. Nothing switches by itself. The time covers the graph's passes only, not the far view, the gamma pass or the menu. Without timestamp queries nothing is shown.

**Varyings:** `PackVaryings` and `PackFragment` carry `v0`–`v7` (locations 4–7 and 9–12).

**Block ids (`PackVertex.block_id`):** the manifest's top-level `block_ids` (at most 64 entries, `namespace:path` or `#namespace:path`) maps block names and tags to numbers from 1 (`render::graph::pack_block_ids`; first match wins, 0 = not named). The engine keeps no list of blocks of its own: names and tags come from the session's registry (`Registry::tags`). The number of each state sits in a seventh column of the layer texture (`TerrainRenderer::set_pack_block_ids`), which the built-in look does not read. The base game's leaves have the tag `render:leaves`.

**Example `breeze`:** `sunlit-shadows` plus swaying leaves (`pack_vertex`, also in the shadow pass) and a water tint (`gbuffer_translucent`). Golden images of `overview`, `material_stand` and `underwater` (software Vulkan, B, Bi and C); without the block ids only the leaves' pixels differ (244 of 57,600 on `material_stand`). Only quad corners move, so a small crack can show where a small face meets the middle of a large one.

**Entity boxes:** every `gbuffer_opaque` pass draws them after the terrain (`GraphRenderer::render_with_entities`), with the same depth. In a pack's pass they go through its `pack_vertex` and `pack_fragment` (`hooks::compose_entities`): `layer` is `0xffffffff`, `block_id` is 0, `albedo` is the box color, the light is the world's at the face, `uv` is zero. The built-in opaque pass draws them with the forward look (fixed face shade and fog). They cast no shadows. Test `entity_boxes_are_drawn_through_graphs` (software Vulkan, B, Bi and C).

## Screen-space ambient occlusion (T1-63)

`render::ssao::SsaoPass`: two full-screen fragment passes over the scene depth. No compute and no normal target, so it serves every terrain path.

- **Input:** the depth image and the projection it was drawn with (`SsaoView`). The normal comes from the depth neighbors, taking the shorter difference on each axis.
- **Samples:** a spiral over the hemisphere, radius 1 block, rotated per pixel: low 6, medium 10, high 16. A surface more than 2 blocks in front of the point does not count.
- **Output:** the color target multiplied by `1 - strength * hidden share` (strength 0.7 in the game); sky is untouched, and the effect fades out from half of the fade distance to it. The fade distance is 160 blocks, or where the fog starts if that is nearer.
- **Off:** the pass is not created or run, so the image is bit-identical.
- **Blur:** the factors go to an `R8Unorm` target first: half the size on low and medium, full size on high (`SsaoQuality::downscale`). The second pass averages the 4×4 factors around each pixel, leaving out those whose depth differs from the pixel's (another surface), and multiplies the color target by the mean. The target is made again only when the depth size changes, not per frame.
- **Timing:** with timestamp queries the two passes are measured as one span; F3 shows it as `ssao` on the `GPU ms` line, in the built-in look too.

Where it runs:

1. **Built-in look:** the world pass ends after the opaque terrain and boxes, the occlusion runs, and a second pass draws the translucent water and the outline on top (`client` app). With the far view on, the far LOD has already written its depth in the terrain's depth space (T1-39), so the one run covers both.
2. **Render graph:** `GraphRenderer::set_ssao`. It runs after the built-in opaque pass and before the translucent layer and the pack's passes.
3. **A version 2 pack with a `gbuffer_opaque` pass of its own** gets none: its targets are not lit color, and it owns its look. A pack that keeps the built-in opaque pass and draws AO in a later pass has no way to say so yet (it would need a manifest flag, a contract change).
4. A pack's graph with the far view on draws the LOD after the graph, so the LOD gets no occlusion there.

Tests: `render` `tests/ssao.rs` (synthetic depth) and golden images per quality in `tests/reference_scene.rs`, which also checks that strength 0 gives the image without the pass.

The GPU cost has not been measured on real hardware.
