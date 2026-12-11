# T1-47. Terrain disappears when flying high

- **Status:** needs-owner (2026-12-05, cloud; owner: look check on the laptop)
- **Depends on:** T1-39
- **Owner:** agent (cloud)

## Goal

Owner report (2026-12-05, with a screenshot): flying high above the ground, the loaded columns disappear. The far LOD around them stays, but the loaded area turns into sky. The loaded terrain must stay drawn at any height.

## Cause

- **The far plane.** The terrain projection's far plane was `render distance + 32` blocks, measured in 3D. From high above, every loaded block is farther than that, so the whole terrain was clipped. The ready mask (T1-32) hides the LOD where columns are ready, so sky showed through.
- **Cave culling.** The traversal limited the vertical distance with the horizontal render radius. From high enough, it never reached the ground.
- **Fog without the far view.** The terrain fog used the 3D distance, so from high above the terrain was fogged out completely. The far LOD already used the horizontal distance.

## Deliverables

- **The far plane** (`client::view`): the horizontal render distance combined with the largest vertical distance from the eye to the world's bottom or top, `hypot(far + 32, height)`. The LOD depth hand-over (T1-39) uses the same plane.
- **Cave culling** (`render::terrain::culling::cave_visible`): new argument `y_range`, the world's mesh-chunk rows.
  - The radius now limits x and z only. The traversal stays inside the world's rows.
  - A camera above or below the world starts from the world's top or bottom row of its column.
  - Test `terrain_far_below_a_high_camera_is_reached`.
- **Fog:** the built-in `pack_fog` and the entity boxes use the horizontal distance, as the far LOD does.
- **Docs:** `meshing-and-rendering.md` (the shader-pack hooks).

## Out of scope / follow-up

- Not checked on the laptop. Look check: fly up to y ≈ 300+ with the far view on and off; the loaded terrain stays, and the LOD meets it.
