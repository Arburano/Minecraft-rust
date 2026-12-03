# T1-31. Far view to 1024 chunks, LOD under shader packs, frame cap, faster initial light

- **Status:** done (2026-12-03, cloud; owner: a play on the PC)
- **Depends on:** T1-30, T1-28, T1-16
- **Owner:** agent (cloud)

## Goal

Owner report and request (2026-12-03), after playing at 24 chunks:

- "LODs do not work: only real chunks are loaded and there is no LOD past them" — fix the LOD, and raise the far view to 1024 chunks;
- "remove the chunk presets, keep only the slider, raise the slider to 128 chunks";
- "any FPS can be set in the settings, but the game is locked at 60";
- "why are new chunks generated so slowly (another engine keeps up with endless flight)".

## Deliverables

- **LOD under version 2 shader packs.** Reproduced on the VM (software Vulkan): with `sunlit-deferred` or `sunlit-shadows` the far view drew nothing, because a render graph clears its own targets and the LOD pass was skipped. Now the LOD is drawn after the graph into the output, only where the graph's scene depth is 1.0 (`LodRenderer::render_behind`, `GraphRenderer::depth_view`/`size`). With the built-in look and version 1 packs the LOD was already drawn (checked with screenshots at 128 and 1024 chunks).
- **Far view to 1024 chunks:** the slider is off / 32–1024 in steps of 32. The LOD projection's near plane is 0.4 × the render distance (at least 2) instead of 2, for depth precision at 16 km. The slider label says when the far view does not reach past the render distance (then it is off).
- **Render distance:** the quality preset buttons are removed (the profile stays in `settings.toml` for fog and mipmaps); the slider goes to **32**, not 128. The light indirection grew from 64 to 80 columns (`INDIRECTION`, the shader's `dims`, `index_dirty` as `u128`), quad capacity 8 M → 12 M. 128 chunks of full data is ≈ 68,000 columns (≈ 30× the area at 24): out of reach of this design, so past 32 the land comes from LOD (to 1024).
- **Frame cap:** `ControlFlow::WaitUntil` woke on the ≈ 15.6 ms Windows timer tick, so every cap became ≈ 60 FPS. The cap now sleeps (`std::thread::sleep`, a high-resolution timer) and yields for the last 0.5 ms. With vsync on, a 60 Hz display still caps at 60.
- **Faster initial light:** a section whose 3 × 3 × 3 box is covered from the sky in every column (lowest heightmap value above the box) and has no emitting block is set dark without a BFS (`ColumnLightStats::buried`; `Section::may_contain`). Test `buried_shortcut_matches_full_relight_at_full_height` compares it with the BFS at the full default height. Initial light p50 7.68 → 3.76 ms per column (classic), 6.92 → 2.92 ms (classic_plus) on the VM.
- **Loader:** up to 96 jobs in flight instead of 32 (the main-thread budgets are unchanged).
- **Diagnostics:** `client` example `load_rate` (embedded session fill rate, then an optional 20 s straight flight), `light` example `initial_light`, `worldgen` example `stage_cost`.

## Measured (cloud VM, 4 vCPU Xeon, release, 1 run each; VM numbers)

- Fill of the whole radius through the embedded server, 3 threads per pool: 16 chunks 4.1 → 3.1 s; 24 chunks 8.1 → 5.1 s; 32 chunks 11.1 s (1 s resolution).
- Flight at 24 chunks (sprinting, fly speed ×1 = 21.8 blocks/s and ×4 = 60.3 blocks/s, the movement cap): nothing within 12 chunks was ever not ready, before or after; the worst not-ready count in the whole radius was 98 of 2401 at ×4 (135 before).

## Out of scope / follow-up

- The PC check: the VM keeps up in flight; the owner's report should be re-checked with this build (FPS with vsync off, LOD with the pack in use, flight at 24).
- LOD colors are the average of each block's top texture, unlit; they look darker than the lit terrain.
- 128 chunks of full data (see above).
