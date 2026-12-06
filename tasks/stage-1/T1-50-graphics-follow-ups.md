# T1-50. Graphics follow-ups from T1-48

- **Status:** in-progress (parts 1 and 2 done 2026-12-06, cloud autopilot; part 3 open)
- **Depends on:** T1-48
- **Owner:** agent (cloud autopilot)

## Goal

Three follow-ups found in T1-48, one commit each:

1. **GPU upload budget.** `WorldView::sync` uploaded every finished mesh batch and light brick in one frame, a spike source when many columns finish at once. Add a per-frame upload budget (the rest carried over, nearest first), measure before/after with `load_rate`, and put it on the Advanced graphics page with a cost label.
2. **Translucent water switch.** Off draws the translucent layer without blending and without the sort; Weak PC turns it off.
3. **Texture filtering.** `RenderSettings::mipmaps` is set by every profile but never used (the block sampler always filters mips linearly). Wire it (a second sampler or a rebind), add "Texture filtering" to the Advanced page, keep the golden images (default unchanged), and test that the Low profile changes the sampler.

## Deliverables

- **Part 1 (done):**
  - `BatchSync::upload_within(budget, near, …)` (`crates/client/src/edit.rs`): dirty batches nearest the player first while the byte budget lasts (8 bytes per quad); the nearest batch with geometry and all removals always go, so loading never stalls and unloads never leak; the rest stay dirty.
  - `Session::set_upload_budget(Option<usize>)` and `pending_uploads()`: `render_updates` hands light sections first (4096 bytes per non-uniform section, uniform ones free), nearest first, carried over in a pending set, then mesh batches with what is left.
  - Setting `upload_budget_mib` (0–16 MiB, 0 = no limit, default 4, Weak PC 1), "Chunk uploads per frame" on the Advanced graphics page (low cost), English and Ukrainian strings.
  - `load_rate` prints the GPU bytes per frame and the `render_updates` time; `UPLOAD_MIB=x` sets the budget.
- **Part 2 (done):** `TerrainRenderer::set_translucent(bool)`: off draws the translucent layer with `fs_translucent` through a pipeline without blending and with depth write, unsorted. `RenderSettings::translucent_water`, setting `translucent_water` (Weak PC off), "Translucent water" on the Advanced page (low cost). Shader packs' own translucent passes (render graphs) are not affected.
- **Part 3 (open):** texture filtering.

## Exit checks

- Unit tests `budget_uploads_nearest_first_and_carries_the_rest`, `nearest_batch_goes_over_the_budget_and_removals_always_go`; render test `solid_water_changes_only_the_water` (skipped without a GPU adapter; it skipped on the cloud VM, so it still needs a run on a machine with Vulkan or lavapipe).
- Measurements in `docs/process/performance-budgets.md` (VM).
- Laptop: frame-time spikes with the budget at 0 (no limit) and at 4 MiB while flying over new terrain; look of solid water.
