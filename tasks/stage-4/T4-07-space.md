# T4-07. Space and planets

- **Status:** needs-owner
- **Depends on:** T4-02, T4-03
- **Owner:** agent (cloud)

## Goal

The `space` capability: vacuum, gravity sources, planets reached by a transition (owner decision 2026-11-27).

## Deliverables

- Space dimension with pressure 0 and point gravity sources; approach zones leading into planet dimensions and back.
- Camera-relative rendering checked at ±10⁶ blocks; `f64` positions for entities and grids end to end.

## Acceptance criteria

- [x] A grid flies from a planet into space and to another planet through the transitions (test).
- [x] Terrain drawn 10⁶ blocks from the origin looks like terrain at the origin (test `render/tests/reference_scene.rs::the_scene_far_from_the_origin_draws_as_at_the_origin`).

## Result

Gravity sources and approach zones in dimension data, grid and player travel through the zones in the node, the `space` capability required for them, camera-relative terrain drawing. See `docs/architecture/dimensions.md` "Implementation (T4-07)" and the report `task-reports/t4-07-space.md`.

Follow-ups: players do not feel gravity sources; entity boxes, grid meshes, the outline and the shadow cascades still draw from the world origin in `f32`; a pack's `Surface.world` stays absolute.
