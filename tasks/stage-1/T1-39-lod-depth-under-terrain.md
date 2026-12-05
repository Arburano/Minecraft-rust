# T1-39. LOD drawn over by ready terrain behind it

- **Status:** needs-owner (cloud part done; laptop look check)
- **Depends on:** T1-32
- **Owner:** agent (cloud) + laptop (look check)

## Goal

A column that is not ready, but whose far LOD is nearer than ready terrain behind it, is drawn over by that terrain. The terrain pass loads the LOD picture and does not test against the LOD's depth (T1-32 follow-up, `lod.md`). Fix it and add a test.

## Design

The far pass has its own reversed-depth buffer (near 1, far = far view + 256). The terrain pass has a standard 0..1 depth with a shorter far plane, and clears it to 1.0. Fix: **hand the LOD's depth over to the terrain depth buffer.**

1. **(done)** Reference math in `render::far`: `lod_view_distance(depth, near, far)` (reversed depth → view distance) and `terrain_depth(d, near, far)` (view distance → terrain depth, clamped to 1.0 beyond the terrain's reach). Test: both match the projection matrices.
2. **(done)** A full-screen pass `LodRenderer::write_terrain_depth(encoder, terrain_depth_view, near_far)`. It reads the far depth texture (`texture_depth_2d`, `textureLoad`), converts with the same two formulas in WGSL, writes `@builtin(frag_depth)`, uses `depth_compare: Always` and writes depth only (no color target). It needs the far depth view created with `TEXTURE_BINDING` usage. The terrain near and far come in a small uniform.
3. **(done)** `app.rs`: when `far_drawn`, run the hand-over, then start the world pass with depth `LoadOp::Load` instead of `Clear(1.0)`. Fragments the ready mask discards keep the far depth at its clear value, which converts to 1.0, so ready columns are never hidden by the LOD.
4. Render graphs (version 2 packs) clear their own targets and already draw the LOD behind the scene (`render_behind`); this task does not change them.
5. Tests: the WGSL validates (naga), and its formulas agree with step 1 through the shared constants. Laptop look check → `needs-owner`.

Cost: one full-screen pass, depth only, when the far view is on.

## Result

- `render::far`: `lod_view_distance`, `terrain_depth` (reference, tested), `LodRenderer::set_planes` and `write_terrain_depth`, with the `vs_full` / `fs_handover` WGSL entry points. The far depth texture is now kept (`StoreOp::Store`) and bindable.
- `client`: `WorldView::write_far_depth`; the world pass loads the depth when the far view drew.
- **Laptop check (owner):** fly so that a not-ready column with LOD stands in front of ready terrain (for example, turn fast at the render distance edge while loading) and see that the LOD is no longer drawn over. Also check that no LOD shows through the terrain at the ready-mask borders, and the frame cost of the extra pass.
- Report: [task-reports/t1-39-lod-depth-under-terrain.md](../../task-reports/t1-39-lod-depth-under-terrain.md).
