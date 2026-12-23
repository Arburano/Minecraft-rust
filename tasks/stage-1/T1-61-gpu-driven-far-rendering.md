# T1-61. GPU-driven far rendering: hierarchy traversal and indirect draws

- **Status:** in-progress (design in `docs/architecture/lod.md` the CPU selection `lod::traversal`, the CPU-time baseline and `LodRenderer::set_selected` done; client wiring, GPU passes, setting and report left)
- **Depends on:** T1-60 (one buffer arena); T1-59 is not required (works for tiles too)
- **Owner:** agent (cloud autopilot) + laptop (GPU measurements → `needs-owner`)

## Goal

The CPU cost of the far view does not grow with the number of far nodes. The GPU walks the LOD hierarchy, chooses levels and writes its own draw commands. All far geometry is drawn with one or a few indirect draws, without the CPU waiting on the GPU.

Owner request (2026-12-07), from the [Voxy review](../../docs/research/voxy-review-2026-12-07.md): GPU-driven rendering with compute shaders (its `traversal_dev.comp`, `prep.comp`, `cmdgen.comp`). Ideas only, never code.

## Design (write it in `render-graph.md` / `lod.md` first)

- **Node hierarchy instead of rings.** A quadtree (tiles) or an octree (voxel sections, T1-59) of nodes. A node is split while its screen-space bounding box exceeds a pixel threshold, a setting ("detail": pixels² per node), so the level follows the screen-space error and there are no ring borders that pop.
- **Same rule on the CPU first.** A CPU traversal with the same rule is the reference implementation and the fallback. It decides which nodes to request; the GPU traversal decides which resident nodes to draw.
- **GPU passes (WGSL compute):**
  1. **prep:** reset counters.
  2. **traversal:** a queue-based walk from the roots. Frustum test; screen-size test; a node whose children are not all resident is drawn itself (no holes).
  3. **cmdgen:** a prefix sum over the visible nodes writes `DrawIndexedIndirectArgs` into an indirect buffer.
  4. **draw:** `multi_draw_indexed_indirect` (with `_count` where `MULTI_DRAW_INDIRECT_COUNT` is supported, else a fixed upper bound with zero-count entries).
- **Data on the GPU:** a node buffer (bounds, level, arena range, child mask, residency), updated by small writes when nodes arrive or leave; no per-frame full uploads.
- **Backends:**
  - **Compute and indirect available** (Vulkan, DX12, Metal): the GPU path.
  - **Path C / GL ES, or GPUs without these features:** keep the CPU traversal and today's per-node draws.
  - Detected at start, shown on F3, and a setting to force the CPU path.
- **Translucent far geometry** (water): gathered into a separate list (as Voxy's `buildtranslucents`), drawn after the opaque pass.

## Deliverables

- **Code:** the design notes; the CPU reference traversal; the GPU passes; the fallback; the "detail" setting (en, uk).
- **Tests:**
  - GPU traversal and the CPU reference choose the same node set on fixed cameras, on software Vulkan in CI;
  - indirect args validated against a CPU-built list;
  - screenshot route: 0 holes, no pops between neighbor frames when moving slowly.
- **Benchmarks (rule 3, before/after):** CPU time of the far pass per frame and GPU time of the far passes (timestamps from T1-41), at far view 256, 512 and 1024. Cloud runs on software Vulkan are for correctness only; real numbers on the laptop (Vega 10, GTX 1660 Ti) → `needs-owner`.
- **Docs:** `lod.md`, `render-graph.md`, `performance-budgets.md`.
- **Report:** `task-reports/t1-61-gpu-driven-far-rendering.md`.

## Out of scope

- Occlusion (T1-62).
- GPU-driven drawing of the near terrain (a later task if the far path proves itself).
