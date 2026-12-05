# T1-41. T1-22 part 2b: translucent pass, setup hooks, GPU timestamps

## What was done

Three autopilot sessions; this report covers all of them.

- **Block data** (`world`): `render_layer = "opaque" | "cutout" | "translucent"` (`RenderLayer`, `BlockProps::render_layer`); water is translucent; documented in `docs/modding/datapacks.md`.
- **Mesher** (`mesh`): `MeshChunkQuads::split_translucent` moves translucent quads into 6 translucent ranges; `RenderBatch` / `PackedBatch` carry them. Proptest against the naive reference split by layer. Bench (VM, 4 vCPU, criterion, 1 run each): `fast_mesh` 49 → 46 µs (no change, p = 0.09), split ≈ 4–8 µs per chunk (`build_split` 143–150 µs vs `build` 132–142 µs).
- **Renderer** (`render::terrain`): translucent ranges uploaded after the opaque ones, a back-to-front draw list per frame, a blended pipeline (`fs_translucent`, alpha blending, depth write off). The client and the built-in Default graph draw water blended after the opaque terrain. Reference goldens with water refreshed on lavapipe (`overview`, `underwater`, `warm-glow-*`, `sunlit-shadows-underwater`).
- **Render graph** (`render::graph`, this session):
  - `gbuffer_translucent` passes are accepted: they run after the deferred passes, blend onto targets already written in the frame (same texture, loaded not cleared), depth-test against `depth0` without writes, sample nothing; refused onto unwritten or history targets. With such a pass, the opaque pass no longer draws the translucent layer.
  - `depth1` is readable after the translucent stage (same texture as `depth0`, since translucent passes do not write depth).
  - GPU timestamps per stage: `render::graph::timing`; `GraphRenderer::enable_timestamps`, `after_submit`, `stage_times`. Device selection enables `TIMESTAMP_QUERY` when the adapter has it. The client shows `GPU ms: …` in the F3 overlay.
- **Tests:** unit tests for the translucent validation, `depth1` and the per-stage summing; GPU tests on lavapipe (llvmpipe, LLVM 20.1.2): `a_translucent_pass_draws_the_water` (an opaque red translucent pass covers 884 of 57,600 pixels of `overview`; an invisible one removes the built-in water, 1.53% of pixels change; outside the water the pictures are equal) and `stages_are_timed_on_the_gpu` (software Vulkan, one run: shadow 8.7, gbuffer_opaque 0.76, deferred 0.78, composite 1.8, final 0.49 ms — not a budget number). `REQUIRE_GPU=1 cargo test --release -p render`: all pass, all golden images unchanged. `cargo clippy --workspace --all-targets` with `-D warnings`, `cargo test -p client`.
- **Docs:** `docs/architecture/render-graph.md` section "Implementation (T1-41, part 2b: the translucent stage)"; T1-22 and T1-41 task files.

## What went wrong

- The software Vulkan driver is not in the cloud image: the first GPU test run printed "skipped: no GPU adapter". Installed `mesa-vulkan-drivers` and re-ran with `REQUIRE_GPU=1`.
- Borrow conflicts when adding timestamp writes to passes recorded inside loops over `self` fields; solved by cloning the query set handle (`wgpu::QuerySet` is a shared handle) and taking the query slot before the attachments are built.

## Issues encountered

- **`setup` not implemented — question for the owner** (in the T1-41 task file): the manifest cannot declare lookup textures. Proposal: a `[lookup]` table with storage formats and sizes, one compute dispatch per lookup at load.
- Stage times are in the F3 overlay, not in the shader-pack menu as the spec says, and there is no over-budget notice yet.
- `depth1` equals `depth0` until translucent passes may write depth.
- Glass and leaves stay `cutout` (drawn with the opaque blocks); only water is blended.
- **Owner checks (laptop):** the look of blended water in game and through a pack, sorting artifacts between batches, the F3 `GPU ms` numbers on the GTX 1660 Ti / Vega 10, and the frame budget with the Default graph.
