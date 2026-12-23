# T1-63. Screen-space ambient occlusion (report, task still in progress)

## What was done

- `render::ssao`: one full-screen fragment pass over the scene depth (low 6, medium 10, high 16 samples), multiplying the color target; fades out by 160 blocks or at the fog start.
- Built-in look (`client`): the world pass is split, so the pass runs after opaque terrain and boxes and before the translucent water and the outline.
- Render graph: `GraphRenderer::set_ssao`, after the built-in opaque pass. Packs with their own `gbuffer_opaque` get none.
- Setting "Screen-space ambient occlusion" (off / low / medium / high) on the Advanced graphics page, en and uk strings, test-mode scenario key `ssao`. Default off, and off in every preset until the look check. The cost label "medium" is a judgment.
- Tests: `tests/ssao.rs` (synthetic depth); in `tests/reference_scene.rs` strength 0 equals the image without the pass on every camera, plus golden images per quality for two cameras. Golden images are from lavapipe (Mesa 25.2.8, VM).
- Release tests of `render` and `client` pass on the VM; clippy with `-D warnings` on the workspace and fmt are clean.

No benchmark numbers: the GPU cost has not been measured.

## What went wrong

- The VM had no Vulkan driver, so GPU tests skipped silently until `mesa-vulkan-drivers` was installed.
- `client --test edit` (`dig_and_place_keep_meshes_and_light_exact`) failed once at `tests/edit.rs:147` (relight) and passed in the 19 runs after it. It does not touch rendering; the cause is unknown.

## Issues encountered

- Left to do: the depth-aware blur, half resolution on the lower modes, F3 GPU timing, `performance-budgets.md`.
- A pack that keeps the built-in opaque pass and draws its own AO later cannot turn this one off without a manifest flag (a contract change, owner's call).
- A pack's graph draws the far LOD after the graph, so the LOD gets no occlusion there.
- The built-in look applies fog inside the terrain shader, so the fade distance is cut to the fog start instead of running the pass before fog.
- The effect is subtle on the reference scene at strength 0.7; the strength needs the look check.
