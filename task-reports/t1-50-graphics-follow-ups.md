# T1-50 report: graphics follow-ups from T1-48

Two cloud autopilot sessions: parts 1 and 2 by session_01LdVRbvJXBHzn5oKYspnt3Z, part 3, the lavapipe test run and this report by session_01LdVRbvDzL3UWKHvTaYnkYQ.

## What was done

- **Part 1: GPU upload budget** (`crates/client/src/edit.rs`, `session.rs`, `settings.rs`, `menu.rs`, `examples/load_rate.rs`):
  - `BatchSync::upload_within(budget, near, …)`: dirty mesh batches nearest the player first while the byte budget lasts; the nearest batch with geometry and every removal always go, so loading never stalls and unloads never leak; the rest stay dirty for the next frame.
  - `Session::set_upload_budget(Option<usize>)`, `pending_uploads()`: light sections first (4096 bytes per non-uniform section), nearest first, then mesh batches with what is left.
  - Setting `upload_budget_mib` (0–16 MiB, 0 = no limit, default 4, Weak PC 1) and "Chunk uploads per frame" on the Advanced graphics page (low cost).
  - Numbers (cloud VM, 4 vCPU, 1 run each, `load_rate 16 3 classic_plus 4`, bytes counted, no GPU): no limit p99 1.41–1.42 MiB, max 2.35 MiB per frame; 1 MiB budget: max 1.00 MiB; 0.5 MiB: max 0.50 MiB; fill time of radius 16 unchanged (3.1–3.2 s). In `performance-budgets.md`.
- **Part 2: translucent water switch** (`crates/render/src/terrain/renderer.rs`): `TerrainRenderer::set_translucent(bool)`; off draws the translucent layer with `fs_translucent` through a pipeline without blending, with depth write, unsorted. Setting `translucent_water` (Weak PC off), "Translucent water" on the Advanced page (low cost).
- **Part 3: texture filtering** (`renderer.rs`, `client` `settings.rs`, `menu.rs`, `view.rs`, `app.rs`):
  - `create_block_sampler(device, mipmaps)`: on is the previous sampler (nearest texels, linear mip blend); off sets `lod_max_clamp = 0`, so only the full-size level is read.
  - `TerrainRenderer::set_mipmaps(device, on)` / `mipmaps()`: rebuilds the sampler and bind group 0 only when the value changes and drops the shadow cascades' bind groups (rebuilt on the next `prepare_shadows`). The client calls it every frame before `prepare` with `RenderSettings::mipmaps`, which the quality profiles already set but nothing used.
  - Setting `texture_filtering: Option<bool>` (`None` = the profile's: off on Low and so on Weak PC); "Texture filtering" on the Advanced page (low cost); English and Ukrainian strings.
- **Docs:** `client-menu-and-updater.md` (Advanced page list), `meshing-and-rendering.md` (quality profiles: mipmaps now used), `performance-budgets.md` (upload budget row).
- **Tests and checks (cloud VM):**
  - `cargo fmt --all`; `RUSTFLAGS="-D warnings" cargo clippy -p render -p client --all-targets`: clean.
  - `cargo test --release -p client`: all pass (including `presets_set_quality_and_custom_is_detected`, which now checks Weak PC has no texture filtering and the override, and the two upload budget tests).
  - `cargo test --release -p render --test reference_scene` on lavapipe (llvmpipe, LLVM 20.1.2, Vulkan; installed in the VM with `mesa-vulkan-drivers`): 15 passed, golden images unchanged.
    - `solid_water_changes_only_the_water`: solid water changes 1.53% of the pixels on "overview" and 5.97% on "underwater", 0% elsewhere; back on is identical.
    - `low_profile_turns_texture_filtering_off`: no mipmaps changes 0.15–19.85% of the pixels depending on the camera (most on "chunk_border" and "overview", where the ground is far and oblique); back on is identical.
- No GPU frame-time numbers for parts 2 and 3: lavapipe timing says nothing about the laptop GPU, and the cost labels stay judgments.

## What went wrong

- The first session ran out of its time budget after part 2; this session took the task over from its "Next step".
- Part 2's render test skipped in the first session ("no GPU adapter"). This session installed lavapipe in the VM and ran the whole reference scene suite, so both render tests have now really run.
- The new render test first only printed the changed share; it now also asserts that some camera sees the sampler change.

## Issues encountered

- **Owner checks (laptop):**
  - frame-time spikes while flying over new terrain with the upload budget at 0 (no limit) and at 4 MiB;
  - the look of solid water;
  - distant ground with texture filtering off (shimmer) and on;
  - the cost labels of the three new options (judgments; T1-52 measures them).
- Low (and Weak PC) now really turn mipmaps off, so their distant ground looks sharper and may shimmer. This was the profiles' intent, but nobody saw it before because the flag was unused.
- Shader packs' own translucent passes (render graphs) ignore the translucent water switch.
