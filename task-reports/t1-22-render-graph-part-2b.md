# T1-22 part 2b: budget notice, block ids, entity boxes

## What was done

The translucent stage and the GPU timestamps were already done (T1-41). This session added what was left for the cloud, except `setup`.

- **GPU cost on the shader-pack tab** (`render::graph::timing::BudgetWatch`, `GraphRenderer::over_budget`, `client` menu): time per stage and total of the running pack; over 16.7 ms (the 60 FPS frame) for 120 measured frames in a row the game shows one notice and the tab offers the built-in look. It does not switch by itself. English and Ukrainian strings.
- **Block ids and varyings** (`render`, `world`, `client`): `PackVaryings` / `PackFragment` carry `v0`–`v7`; `PackVertex.block_id` comes from the manifest's new top-level `block_ids` (block names and `#tags`, at most 64). `world::Registry::tags` is new; the layer texture has a seventh column. The base game's leaves have the tag `render:leaves`.
- **Example pack `docs/examples/shaderpacks/breeze`:** waving leaves (also in the shadow pass), a water tint in `gbuffer_translucent`, sun shadows and TAA; golden images `breeze-{overview,material_stand,underwater}`.
- **Entity boxes through graphs:** drawn in every `gbuffer_opaque` pass; through the pack's `pack_vertex` / `pack_fragment` in a pack's pass, with the forward look in the built-in one.
- **Docs:** `render-graph.md`, `packs.md`, `datapacks.md`, the task file.

**Tests** (cloud VM, software Vulkan lavapipe, `REQUIRE_GPU=1`, release): `cargo test -p render -p client -p world` passes, 22 of 22 reference scene tests; no existing golden image changed. New: budget watch unit test, menu test for the tab, block id mapping and validation, entity shader composition, `breeze_pack_has_golden_images_and_only_named_blocks_wave` (the block ids change 244 of 57,600 pixels of `material_stand`), `entity_boxes_are_drawn_through_graphs` (the box covers 714 pixels on B, Bi and C). `cargo clippy` on the three crates with `-D warnings` is clean. No benchmarks: nothing here is an optimization, and no hardware numbers were taken.

## What went wrong

- The build directory is shared with another agent's worktree. Cargo gives the same artifact names to both, so one `client` test build linked against a `render` library built from the other worktree and failed with missing items. The final run touched all sources, built with `--no-run` and ran copies of the test binaries. The same can make the other worktree use artifacts built here.
- A first full test run did not fit in the 10-minute limit of one command and was rerun in the background.

## Issues encountered

- **`setup` is not implemented.** The manifest has no way to declare lookup textures; the question is open for the owner in [T1-41](../tasks/stage-1/T1-41-translucent-pass.md). Colored shadows (`shadowcolor`) are also still refused.
- **Manifest addition:** `block_ids` is a new key of hook version 2 (additive, unknown to older builds, which refuse the pack). The spec only said `PackVertex` has a block id; numbers of block states differ between builds, so a pack has to name its blocks. No ADR change, but the owner may want to check the form.
- `PackVertex` still lacks tangent, UV, bucket, light and the AO corner value from the spec, and `PackFragment` has no block id (a pack can pass it in a varying).
- Greedy quads move only at their corners: a waving block can show a small crack where a small face meets the middle of a large one.
- Entities cast no shadows; moving grids and the block outline are still not drawn while a version 2 pack is active.
- The measured GPU time covers the graph's passes only (not the far view, gamma or the menu).
- **For the owner's laptop:** the look of `breeze`, the GPU times and the notice on the GTX 1660 Ti / Vega 10, the frame budget with the Default graph, CPU recording time with shadows.
