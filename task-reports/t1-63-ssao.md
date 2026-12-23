# T1-63. Screen-space ambient occlusion (report; the owner checks are left)

## What was done

- `render::ssao`: two full-screen fragment passes over the scene depth. The first writes the occlusion (low 6, medium 10, high 16 samples) to an `R8Unorm` target, half resolution on low and medium; the second averages 4×4 of them, skipping other depths, and multiplies the color target. Fades out by 160 blocks or at the fog start. The target is re-made only when the depth size changes.
- GPU time of both passes with timestamp queries, on the F3 `GPU ms` line as `ssao`, in the built-in look and with a pack graph.
- Built-in look (`client`): the world pass is split, so the pass runs after opaque terrain and boxes and before the translucent water and the outline.
- Render graph: `GraphRenderer::set_ssao`, after the built-in opaque pass. Packs with their own `gbuffer_opaque` get none.
- Setting "Screen-space ambient occlusion" (off / low / medium / high) on the Advanced graphics page, en and uk strings, test-mode scenario key `ssao`. Default off, and off in every preset until the look check. The cost label "medium" is a judgment.
- Tests: `tests/ssao.rs` (synthetic depth); in `tests/reference_scene.rs` strength 0 equals the image without the pass on every camera, plus golden images per quality for two cameras. Golden images are from lavapipe (Mesa 25.2.8, VM); they were regenerated for the blur.
- On the synthetic scene the mean step between neighboring pixels along the crease is 1.5 / 0.7 / 1.9 (of 255) for low / medium / high; the test limit is 4. This is one deterministic run on the VM, and there is no "before blur" number.
- Release tests of `render` and `client` pass on the VM (again after the blur and timing changes); clippy with `-D warnings` on the workspace and fmt are clean.

No benchmark numbers: the GPU cost has not been measured.

## What went wrong

- The VM had no Vulkan driver, so GPU tests skipped silently until `mesa-vulkan-drivers` was installed.
- `client --test edit` (`dig_and_place_keep_meshes_and_light_exact`) failed once at `tests/edit.rs:147` (relight) and passed in the 19 runs after it. It does not touch rendering; the cause is unknown.

## Issues encountered

- Owner: look check in the game (strength 0.7, halos or blockiness at half resolution on low and medium), and F3 `ssao` ms per mode on the laptop for `performance-budgets.md`. No numbers are there yet, so it is unchanged.
- The blur weighs by depth only, so on surfaces seen at a grazing angle far away it averages fewer pixels and leaves more noise.
- A pack that keeps the built-in opaque pass and draws its own AO later cannot turn this one off without a manifest flag (a contract change, owner's call).
- A pack's graph draws the far LOD after the graph, so the LOD gets no occlusion there.
- The built-in look applies fog inside the terrain shader, so the fade distance is cut to the fog start instead of running the pass before fog.
- The effect is subtle on the reference scene at strength 0.7; the strength needs the look check.
