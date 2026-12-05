# T1-41. T1-22 part 2b: translucent pass, setup hooks, GPU timestamps

- **Status:** in-progress
- **Depends on:** — (continues [T1-22](T1-22-render-graph-hook-v2.md))
- **Owner:** agent (cloud autopilot); the GPU look and numbers go to the owner

## Goal

The cloud part of T1-22 part 2b: blended translucent geometry (water) drawn after the opaque terrain, back to front; the render graph accepts `gbuffer_translucent` and `depth1`; `setup` hooks; optional GPU timestamps per stage. The detailed plan lives in the T1-22 task file ("Part 2b plan").

## Progress

1. **Done:** `render_layer = "opaque" | "cutout" | "translucent"` in block data (`world::RenderLayer`, `BlockProps::render_layer`); water is translucent.
2. **Done:** `MeshChunkQuads::split_translucent` moves the quads of translucent states into 6 translucent ranges; `RenderBatch` / `PackedBatch` carry them. Proptest against the naive reference split by layer; `mesh_chunk/build_split` bench (numbers in the T1-22 file).
3. **Done:** the renderer uploads the translucent ranges after the opaque ones and builds a back-to-front draw list (`TerrainRenderer::translucent_draws`); a blended pipeline (`fs_translucent`, alpha blending, depth write off) draws them with `render_translucent` after the opaque terrain and the entity boxes (client) or after the opaque terrain in the built-in pass of the render graph; packs with their own G-buffer draw them through their opaque pipeline as before. The client splits water out in mesh jobs and edits. The reference scene does the same; its water golden images were refreshed on lavapipe (llvmpipe, LLVM 20.1.2): `overview`, `underwater`, `warm-glow-*`, `sunlit-shadows-underwater` (custom G-buffer packs keep opaque water, so `sunlit-deferred-*` are unchanged).
4. **Partly done (2026-12-05):** graph validation accepts `gbuffer_translucent` passes (they blend onto targets written earlier, keep their slot, sample nothing) and `depth1` after them; `GraphRenderer` runs them after the deferred passes with a blended pipeline (`geometry_pipeline(.., blend = true)`: alpha blending, depth test without writes), and the opaque pass then skips the translucent layer. Unit tests and the GPU test `a_translucent_pass_draws_the_water`; `render-graph.md` section "Implementation (T1-41)". **Todo:** `setup`; GPU timestamps.
5. **Owner:** GPU look and numbers.

## Acceptance criteria

- [x] Translucent quads are split exactly by layer (proptest vs the reference).
- [x] Water is blended over the terrain behind it, batches back to front, without depth writes (reference scene goldens).
- [x] The Default graph draws the translucent pass; packs may declare `gbuffer_translucent`.
- [ ] Laptop look check and frame numbers (owner).
