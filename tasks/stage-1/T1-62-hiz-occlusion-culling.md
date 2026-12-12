# T1-62. Hierarchical-Z occlusion culling for the far view

- **Status:** todo
- **Depends on:** T1-61
- **Owner:** agent (cloud autopilot) + laptop (GPU measurements → `needs-owner`)

## Goal

Far nodes hidden behind nearer mountains, hills and buildings are not drawn. The GPU culls them from a depth pyramid before drawing.

Owner request (2026-12-07), from the [Voxy review](../../docs/research/voxy-review-2026-12-07.md): Hi-Z occlusion culling (its `HiZBuffer`, `HierarchicalOcclusionTraverser`, `hiz.comp`). Ideas only, never code.

## Design

- **Depth pyramid.** Build a max-reduced (reversed depth: the farthest value per texel) mip chain of the scene depth in a compute pass. Source: the near terrain's depth (after the T1-39 hand-over) and the previous frame's far depth, reprojected.
- **Two-phase culling, so nothing that just appeared is missed:**
  1. Draw the nodes visible last frame.
  2. Build the pyramid.
  3. Test the rest against it and draw the newly visible ones.

  The plan notes the simpler one-phase variant and why it was not chosen.
- **Node test.** Project the node's bounding box, pick the mip whose texel covers it with 2×2 texels, and compare its nearest depth with the pyramid. Conservative near the camera and the screen edges; nodes that intersect the near plane are always drawn.
- **In the traversal (T1-61):** an occluded node is not drawn and its children are not visited.
- **Fallback.** The CPU path (no compute) has no occlusion culling; that is acceptable.
- **Debug view on F3:** culled node count and the pyramid levels.

## Deliverables

- **Code:** the pyramid pass; the two-phase culling in the T1-61 passes; the debug view.
- **Tests:**
  - a scene with a wall in front of far terrain: the hidden nodes are culled;
  - a camera turn: no node visible in the final image is missing (screenshot compare with culling on and off, on software Vulkan).
- **Benchmarks (before/after):** drawn triangles and GPU time of the far pass in a valley, on a plain and from a mountain top, at far view 512. Laptop numbers → `needs-owner`.
- **Docs:** `lod.md`, `render-graph.md`, `performance-budgets.md`.
- **Report:** `task-reports/t1-62-hiz-occlusion-culling.md`.
