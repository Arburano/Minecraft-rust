# T4-07: Space and planets

## What was done

Part 1 (commit `1fed55f`): space data and travel.

- `crates/world/src/dimension.rs`: `[[physics.sources]]` gravity sources (`GravitySource`, `DimensionPhysics::gravity_at`: inverse square outside the radius, linear inside) and `[[transition]]` approach zones (`Transition`). Validation: positive radius, gravity 0–1000 m/s², min < max, no zone into its own dimension; `from_mods` checks that the target exists and that an arrival point is not inside one of the target's zones.
- `crates/sim/src/grids/physics.rs`: the sources' pull at a grid's center of mass. Test `a_gravity_source_pulls_a_grid_in_vacuum`.
- `crates/server`: `World::take_grids_in`, `Node::with_transitions`, `Node::grid_travels`; after each world step the node moves players and grids whose center is in a zone. A grid that the target refuses goes back. The server refuses a build with sources or zones unless a mod requires `space`; `capabilities.rs` registers the `Space` subsystem.
- Test `crates/server/tests/space.rs`: a grid lifts off planet `alpha`, arrives in `space`, a source pulls it into planet `beta`'s zone, it arrives with its velocity and falls under beta's gravity; a player goes through the same zones. Three runs in a row pass.

Part 2: camera-relative terrain drawing.

- `crates/render/src/terrain/renderer.rs`: `CameraUniform` gains `view_proj_rel` and `origin`; `CameraParams::relative: Option<RelativeView>` (`None` = the old absolute drawing, used by tools and tests). `TerrainRenderer::set_jitter` replaces `set_view_proj` and shifts both projections for TAA.
- `terrain-common.wgsl`, `hooks.rs`: the vertex shader subtracts `origin` from the batch position in integers; a new varying `rel` (location 8) carries the camera-relative position, and texture coordinates, light lookups, smooth light and biome tint use it. `view_proj` and `world` stay absolute, so the pack contract (and all golden images) is unchanged.
- `crates/client/src/view.rs`: the game view draws with `RelativeView` from the `f64` eye.
- Test `the_scene_far_from_the_origin_draws_as_at_the_origin`: each of the 7 reference scenes moved by 10⁶ blocks. Camera-relative drawing differs from the original in 0.00 % of the pixels; absolute `f32` drawing differs in 6.1–89.7 % (software renderer in the cloud VM, one run).
- Checks: `cargo fmt`, `cargo clippy --workspace --all-targets` with `-D warnings`, release tests of `render`, `client`, `sim`, `world`, `server` (all features).

## What went wrong

- The first trip test never reached space's zone: lifted at three times its weight, the grid climbed above the zone's y range. Fixed by giving the test zone a ±1000 y range.
- After moving the vertex shader only, the far scenes still differed in 3.5–22 % of the pixels: the fragment shader took texture coordinates and light cells from the absolute `f32` position. Fixed with the `rel` varying.
- The TAA jitter test failed: the jitter only shifted `view_proj`, which no longer draws. `set_jitter` now shifts both projections.

## Issues encountered

- Players do not feel gravity sources (only grids do); the movement profile has one uniform gravity.
- Entity boxes, grid meshes, the block outline and the shadow cascades still draw from the world origin in `f32`: correct near the origin, imprecise at 10⁶. The deliverable "f64 positions end to end" holds in the simulation and for terrain only.
- Two bodies arriving at the same `at` point can overlap; the engine does not search for free space.
- A pack's `Surface.world` is absolute `f32`; a pack that needs exact positions far from the origin needs the relative position (follow-up).
- Needs the owner: no shipped build has a space dimension yet, so the look and feel of a trip has not been played.
