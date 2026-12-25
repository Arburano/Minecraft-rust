# T1-22. Programmable render graph and shader-pack hook version 2

- **Status:** in-progress (part 1 done 2026-11-28: graph, G-buffer/deferred/composite/final, vertex hooks, client; part 2a done 2026-12-01: shadows with cascades, TAA jitter, the `sunlit-shadows` example; part 2b: translucent, setup, timestamps; owner: laptop numbers)
- **Depends on:** T1-19, T1-21
- **Owner:** agent (cloud) + owner's laptop

## Goal

Implement the render graph from [`render-graph.md`](../../docs/architecture/render-graph.md): the engine's stages (setup, shadow, opaque G-buffer, deferred, translucent, composite, final), declared render targets, vertex hooks with bounded displacement, and shader packs with `hook_version = 2`. Hook version 1 packs keep working.

## Deliverables

- `render::graph`: pass and target declarations, validation (pure, tested without a GPU), target allocation with aliasing, barriers.
- The built-in Low (forward) and Default graphs; Default must reproduce the hook version 1 look on the T1-21 scene within tolerance.
- Vertex hooks in the engine's vertex shaders for paths B/Bi/C; culling boxes grown by `max_displacement`.
- Shadow pass with cascades, drawing shadow casters from the same quad buffers.
- The `PackFrame` uniform block, previous-frame matrices, TAA jitter.
- GPU timestamps per stage shown in the shader-pack menu; the over-budget notice.
- A sample version 2 pack in `docs/examples/shaderpacks/` (waving leaves, sun shadows, simple water tint) with golden images.
- `docs/modding/packs.md` updated with hook version 2.

## Progress

- **Part 1 (done, cloud):**
  - `render::graph` (manifest v2, validation, allocation with aliasing and history);
  - `GraphRenderer` (pack G-buffer or built-in opaque, deferred, composite, final);
  - vertex and fragment hooks on B/Bi/C with a culling margin;
  - `PackFrame` with previous-frame matrices, 32 options;
  - built-in Default graph;
  - the example pack `sunlit-deferred` with golden images;
  - client loading with fallback.

  Report: [t1-22](../../task-reports/t1-22-render-graph-part-1.md).
- **Part 2a (done, cloud):** shadow pass with cascades (`[shadow]`, `shadow` stage, `shadowtex0`, `pack_shadow`), TAA jitter (`jitter = true`, `pack_frame.jitter`), the example pack `sunlit-shadows` with golden images. Report: [t1-22 part 2a](../../task-reports/t1-22-render-graph-part-2a.md).
- **Part 2b (cloud part done 2026-12-25 except `setup`; [report](../../task-reports/t1-22-render-graph-part-2b.md)):** the over-budget notice and the GPU time per stage on the shader-pack tab; eight varyings, `PackVertex.block_id` from the manifest's `block_ids` (block names and tags), the `breeze` example (waving leaves, tinted water) with golden images; entity boxes through graphs. **`setup` waits for the owner** (the lookup-table question in T1-41). The laptop numbers are the owner's.
- **Part 2b (original plan):** translucent geometry from the mesher (a separate quad range per batch, back-to-front order), the built-in translucent pass on the forward path, `gbuffer_translucent` and `depth1`; then the rest of the list below.
- **Part 2b plan (T1-41, survey 2026-12-05):**
  1. **(done 2026-12-05)** **Data:** blocks only have `transparent` (the meshing mask: glass, water, leaves). Blending needs its own flag: add `render_layer = "opaque" | "cutout" | "translucent"` to block data (`world::registry`, default from `transparent`: `cutout`); `water.toml` → `translucent`; glass and leaves stay `cutout`. Document in `docs/modding/datapacks.md`. No world format change.
  2. **(done 2026-12-05)** **Mesher:** done as a split after meshing: `MeshChunkQuads::split_translucent(is_translucent)` moves the quads of translucent states into `translucent: [Vec<Quad>; 6]` (greedy quads never mix states, so the split is exact; `fast_mesh` itself is unchanged); `RenderBatch` / `PackedBatch` carry the 6 translucent ranges; `reference::covered_faces` covers both. Proptest `translucent_split_matches_reference_by_layer`. Bench (VM, 4 vCPU, criterion, 1 run each): `mesh_chunk/fast_mesh` 49 → 46 µs (no change, p = 0.09), `build` 132 → 138–142 µs (VM noise range, second run p = 0.32), new `build_split` 143–150 µs (split ≈ 4–8 µs per chunk). The client does not call the split yet: step 3 calls it together with drawing the translucent ranges, so water never disappears in between. Original plan text: `fast_mesh` / `MeshChunkBuilder::build` split the quads of `translucent` states into a second range per direction (same 8-byte `Quad`), so a batch has opaque and translucent quad ranges (`mesh::batch`, `RenderBucket::PackedVoxelQuads` keeps both, a `translucent` count beside the 6 direction ranges). Test against `reference::naive_faces` split by layer; `fast_mesh` bench before and after.
  3. **(done 2026-12-05)** Blended pipeline `fs_translucent` (alpha blending, depth write off) drawn by `render_translucent` after the opaque terrain and entity boxes in the client and after the opaque terrain in the Default graph's built-in pass; custom G-buffer packs draw the translucent ranges with their opaque pipeline until step 4; the client calls `split_translucent` in mesh jobs and edits. Earlier: CPU side done: `upload_batch` stores the translucent ranges after the opaque ones (`GpuBatch::tdirs`), `prepare` builds `translucent_draws()` (one draw per batch, back to front by batch-center distance, `back_to_front` + test). Original plan: **Renderer (`render::terrain`):** keep the translucent ranges in the arena; draw them after the opaque pass with alpha blending, depth test on, depth write off, batches sorted back to front by distance from the camera (sort the resident batch list per frame only when the camera crosses a batch boundary).
  4. **(translucent part done 2026-12-05, see T1-41)** **Graph:** allow `gbuffer_translucent` (validation in `render::graph` stops refusing it), `depth1` = depth after translucent, the built-in Default graph uses the step 3 pass; then `setup` and GPU timestamps (`wgpu::Features::TIMESTAMP_QUERY`, optional) per stage in the shader-pack menu.
  5. GPU look and numbers → `needs-owner`.
- **Part 2 as planned:**
  - shadow pass with cascades;
  - `gbuffer_translucent` and `depth1`;
  - `setup`;
  - TAA jitter;
  - 8 varyings, block ids and tags in `PackVertex` (waving leaves);
  - GPU timestamps per stage in the menu and the over-budget notice;
  - entity boxes through graphs;
  - laptop numbers.

## Acceptance criteria

- [x] Hook version 1 packs and the built-in look are unchanged on the T1-21 golden images.
- [ ] With the built-in Default graph, the stage 1 exit numbers still hold on Vega 10 (Low profile) and the frame budget holds on the GTX 1660 Ti (Default); before/after numbers in the report.
- [ ] CPU command recording stays ≤ 1 ms p95 with the sample version 2 pack.
- [x] A pack with an invalid graph or shader falls back to the built-in look with a message naming the pass.

## Out of scope

Iris-format packs (open question 17), mesh shaders, ray queries, `SmoothMesh` and `WaterSurface` buckets (ADR-0016).
