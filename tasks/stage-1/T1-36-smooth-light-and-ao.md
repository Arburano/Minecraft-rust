# T1-36. Smooth light and ambient occlusion

- **Status:** needs-owner (2026-12-05, cloud; owner: look and frame cost on the laptop)
- **Depends on:** T1-35
- **Owner:** agent (cloud)

## Goal

Soft light across faces and darkened inner corners, as in classic voxel games. The owner decided on 2026-12-05 for option (b): do it in the fragment shader from the 3D light atlas, not per vertex in the quad, so greedy merging and light edits stay as cheap as before. The owner also wants it to be switchable on weak PCs.

## Deliverables

- **Shader** (`terrain-common.wgsl`): `smooth_light(world, normal)` returns block light, sky light and an AO factor.
  - Corners average the four front-layer cells around them; the fragment blends the corners bilinearly.
  - AO uses the classic corner levels.
  - "Covered" means light 0 next to a lit front cell, so no new GPU data is needed.
  - `terrain_shade` uses it when `camera.fog.z` is set and multiplies the color by the AO factor.
- **Renderer:** `TerrainRenderer::set_smooth_light`; off by default.
- **Settings:**
  - `RenderSettings::smooth_light` comes from the profile (off on Low).
  - `Settings::smooth_lighting` overrides it.
  - A checkbox and a note in the Graphics tab, in English and Ukrainian.
  - The change applies at once.
- **Test:** `smooth_light_has_its_own_golden_images`, with 7 new `smooth-*` golden images (lavapipe).
- **Docs:**
  - `lighting.md`, "Smooth light and AO";
  - `meshing-and-rendering.md`;
  - `packs.md`.

## Out of scope / follow-up

- The frame cost on a real GPU (9 light reads per fragment instead of 1) and the look check on the laptop.
- Real occupancy, so that leaves and glass occlude, would need an atlas format change.
- The graphics settings pages (T1-48) take over this checkbox.
