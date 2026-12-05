# T1-33. Trees in the far LOD, zoom, LOD colors, vsync at 30 FPS

- **Status:** done (2026-12-04, cloud; owner checked on the laptop 2026-12-05)
- **Depends on:** T1-32
- **Owner:** agent (cloud)

## Goal

Owner report (2026-12-04), playing the T1-32 build:

- The game is locked at 30 FPS instead of 60 (the counter never shows more than 30).
- The LOD shows only the terrain; trees and other blocks should become LOD too, with several levels chosen by distance, and an algorithm that turns the original textures into LOD levels by itself.
- Maybe a zoom on Alt, with the LOD changing where the view is zoomed.
- Questions: how to make light and meshing faster to speed up chunk generation; is it worth splitting the work between the discrete and the integrated GPU?

## Deliverables

- **60 FPS with vsync.** On the switchable-graphics laptop, FIFO presentation through the integrated GPU paced the GTX 1660 Ti at 30 FPS on a 60 Hz display (seen before in T1-25). Vsync now uses Mailbox where the surface offers it (no tearing, no FIFO pacing), and the frame cap is the monitor's refresh rate (`present_mode`, `vsync_cap`; test `vsync_prefers_mailbox_and_caps_at_the_refresh_rate`). Without Mailbox it stays `AutoVsync`.
- **Trees in the LOD.** `worldgen::stages::trees_in_column` makes the tree decisions without writing blocks; `TreePlacer` uses it, so the two cannot disagree (worldgen tests unchanged). The server draws crowns over the tile samples: real trees at levels 1–3 (covered share of each cell), the biome's density at levels 4–5. Test `forests_show_their_canopy_at_every_level`.
- **Zoom.** Hold Alt: 4× (the wheel sets 2–16× while held), eased, slower mouse. Far tiles in the zoomed cone become `log2(zoom)` levels finer (`lod::refine_in_view`, test `a_zoom_refines_the_tiles_ahead_only`). `FarView` keeps the old tiles drawn until the new ones over them are shown (test `a_zoom_keeps_coarse_tiles_until_the_fine_ones_arrive`).
- **LOD colors from the textures.** `textures::lod_colors`: top and side colors, averaged in linear light, weighted by alpha, from the 16 × 16 mip. Walls use the side color. Test `lod_colors_average_in_linear_light`.
- Docs: `lod.md` ("Trees, zoom and colors"), `client-menu-and-updater.md` (vsync).

## Measured (cloud VM, 4 vCPU, release; VM numbers, 1 run)

- Tile encoding with canopy: level 1 0.9 ms, level 2 1.0 ms, level 3 2.0 ms, level 4 0.8 ms, level 5 1.0 ms per tile.

## Out of scope / follow-up

- The 30 FPS fix is not checked on the laptop; the cause is inferred from the T1-25 runs (vsync `present` pacing on the GTX 1660 Ti) and the symptom.
- Other blocks than trees (edits, buildings) still do not reach the LOD: tiles come from the generator. That needs the server's LOD pyramid of the real world (the voxel rings at the top of `lod.md`).
- Sampling the block textures (their mip chain) in the LOD shader instead of one color per sample: needs the texture array in the far pass and a check on a real GPU.
- Light and meshing speed: see the owner answer in the task report.
