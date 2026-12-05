# T1-47 report: terrain disappears when flying high

## What was done

- **`crates/client/src/view.rs`:**
  - The terrain far plane is now `hypot(render distance + 32, the largest vertical distance from the eye to the world's bottom or top)`. It was `render distance + 32`.
  - The LOD depth hand-over gets the same plane.
  - Cave culling gets the world's mesh-chunk rows.
- **`crates/render/src/terrain/culling.rs`:** `cave_visible` takes `y_range`.
  - The radius limits only x and z, and the traversal stays inside the world's rows.
  - A camera outside the world starts from the world's edge row of its column.
  - New test `terrain_far_below_a_high_camera_is_reached`; the earlier tests pass with the new argument.
- **`crates/render/src/terrain/hooks.rs`, `entities/boxes.wgsl`:** the default fog uses the horizontal distance, as the far LOD already did.
- **`crates/client/examples/screenshot.rs`:** follows the new argument.
- **Docs and tasks:**
  - `meshing-and-rendering.md`;
  - the task file and the `tasks/README.md` row;
  - the autopilot queue row.
- **Tests:** `cargo test --release -p render -p client` passes. Fmt and clippy with `-D warnings` are clean.

## What went wrong

None.

## Issues encountered

- The fix is not checked on a real GPU. The cause comes from the owner's screenshot and from the code: with the far view on, the hole has the exact shape of the ready area, which the LOD's ready mask hides.
- The far plane now always covers the whole world height, so near the ground it is about 1.5× deeper than before (≈ 335 instead of 224 blocks at 12 chunks). With a 0.1 near plane the depth precision is still fine at that range. The frustum culls nothing more vertically than before, but the horizontal fog still ends at the render distance.
- The fog change alters the look of the built-in `pack_fog`. It is no longer bit-identical to T1-11. A shader pack that defines its own `pack_fog` is not affected.
