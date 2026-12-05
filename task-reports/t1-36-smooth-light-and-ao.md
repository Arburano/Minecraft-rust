# T1-36 report: smooth light and ambient occlusion

## What was done

- **`crates/render/src/terrain/terrain-common.wgsl`:** `smooth_light` and `AO_CURVE`. `terrain_shade` switches on `camera.fog.z` and multiplies the color by the AO factor before the fog. The opaque and translucent fragment shaders both go through it.
- **`crates/render/src/terrain/renderer.rs`:** a `smooth_light` flag, `set_smooth_light`, and the flag written into the camera uniform. The shadow cascades keep it off.
- **`crates/render/src/terrain/profiles.rs`:** `RenderSettings::smooth_light`, off on Low and on otherwise.
- **`crates/client`:**
  - `Settings::smooth_lighting`, applied live (`with_live`);
  - a checkbox and a note in the Graphics tab;
  - `WorldView` passes the setting to the renderer every frame;
  - strings in `en.toml` and `uk.toml`.
- **Test:** `crates/render/tests/reference_scene.rs` gets `smooth_light_has_its_own_golden_images`, with 7 golden images `smooth-*.png` written on lavapipe.
- **Pixels changed by smooth light** (beyond the comparison's tolerance, one run on lavapipe):

  | Camera | Changed |
  | --- | --- |
  | overview | 0.8% |
  | material_stand | 1.5% |
  | light_ramp | 1.9% |
  | underwater | 1.7% |
  | sky_shaft | 2.5% |
  | chunk_border | 8.6% |
  | white_furnace | 26.8% |

  The changes show where expected: darker inner corners of the stairs, a gradient at the foot of walls, smoother torch light.
- **Docs:** `lighting.md`, `meshing-and-rendering.md`, `packs.md`.
- **Checks:**
  - clippy with `-D warnings` is clean on the workspace;
  - `cargo test --release -p render -p client` passes.

## What went wrong

None.

## Issues encountered

- **No occupancy volume.** The task row planned AO from an occupancy volume. It was done without new GPU data instead: a front-layer cell counts as covered when its light is 0 next to a lit front cell. That keeps the atlas at 32 MB and needs no change to the upload. The limits:
  - no occlusion in the dark (front light below 2);
  - blocks that let light through (leaves, glass) do not occlude.

  A real occupancy volume is a follow-up if the look needs it.
- **Light reads.** Smooth light reads 9 cells per fragment (18 texture loads with the indirection) instead of 1. Its cost on the laptop GPU is not measured; that is a laptop check. The setting can turn it off, and it is off on Low.
- **The scheme.** Smooth light is the classic per-corner average blended over the face, computed per fragment. It is not a 3D filter of the light field, so light does not bleed through walls.
