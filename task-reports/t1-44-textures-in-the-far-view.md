# T1-44. Block textures in the far view (report)

## What was done

- `client::textures::lod_materials`: one detail layer per block texture (color over the mean, at most 16 × 16, with mips); `LodColors` alpha bytes name it. Vertices stay 16 bytes.
- `render::far::LodRenderer`: material array texture, `set_materials`, `set_textured`; the fragment shader scales the face color by the material.
- Setting `far_textures` (en, uk), off by default.
- `far_preview` with `TEXTURES=1` draws it.
- Tests (cloud VM, lavapipe): `cargo test --release -p client -p render -p lod` passes; clippy `-D warnings` on those crates is clean. New checks cover the materials on the CPU side.
- Looked at one camera (seed 2026, far view 64): grain on water, side texture on grass walls; no holes.

## What went wrong

None in this task. A T1-61 test failed in the first full run because it could stop one frame early; fixed in the test.

## Issues encountered

- No GPU test compares the textured picture with a reference image.
- Frame cost of the extra texture read is not measured (the "low" cost label is a judgment).
- A level-*n* tile sits *n*/2 blocks lower than the terrain, so wall textures are shifted by that much.
- Walls repeat the surface block's side texture over their whole height.
- The game itself was not run with the setting on.
