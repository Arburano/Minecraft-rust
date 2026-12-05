# T1-32. LOD under loading columns, frame-rate-independent loading, GPU choice

- **Status:** done (2026-12-04, cloud; owner checked on the laptop 2026-12-05)
- **Depends on:** T1-31
- **Owner:** agent (cloud)

## Goal

Owner report (2026-12-04), playing the T1-31 build:

- "Loading terrain" still shows up when new chunks load; can generation be instant?
- At the seam between LOD and chunks, the LOD disappears, there is a void, and only then the chunk appears; make the change smooth.
- The menu shows only the integrated Vega whatever GPU is chosen in the settings.

## Deliverables

- **LOD stays until the terrain is drawn.** Level-1 tiles now also lie under the full-data area (`lod::ring_tiles`). The far renderer has a ready mask: an `R8Uint` 128 × 128 toroidal texture of the columns whose mesh chunks are all ready. The LOD discards fragments over those columns, so a column changes from LOD straight to terrain. The far pass uses reversed depth (near 1, far = far view + 256), so tiles can be drawn right next to the player. Checked with screenshots (xvfb + lavapipe): built-in look and `sunlit-shadows`, two frames after joining (LOD where columns are loading) and 300 frames after (all terrain).
- **Loading does not slow down with the frame rate.** The loader's per-tick budgets were fixed per frame, so at 30 FPS it loaded half as fast. They now scale with the time since the last tick, 1× at 60 ticks a second up to 4× (`loading::budget_scale`).
- **GPU choice.** `attempt_order` ranked the backend before the GPU class. If Vulkan lists only the integrated GPU (the AMD switchable-graphics layer), it beat the discrete GPU on DX12. The order is now: name match, the user's backend if chosen, GPU class, default backend order, name. Test `a_discrete_gpu_beats_an_integrated_one_on_an_earlier_backend`. The settings have a GPU list (the GPUs found at startup) instead of a name text field. Under it, the GPU in use is shown, with why any other was not used (device creation failed, or it cannot show the window).
- `load_rate` example: `FPS=n` simulates the frame rate.

## Measured (cloud VM, 4 vCPU, release; VM numbers)

- `load_rate 24 3`, whole radius ready: 30 FPS 12.1 → 6.1 s; 60 FPS 5.1 s before and after (2 runs each after).
- Flight at 30 FPS, ×4 (60 blocks/s): within 12 chunks always ready; at worst 111 of 2401 columns not ready in the radius.

## Out of scope / follow-up

- The GPU fix is not checked on the laptop. The cause is inferred from the selection order and the laptop's known AMD layer behavior; the settings now show what was chosen and why.
- A not-ready column whose LOD is nearer than ready terrain behind it is drawn over by that terrain (the terrain pass loads the LOD picture and does not test its depth).
- "Instant" generation: generation is ≈ 0.8 ms per column; what remains is light, meshing and the main-thread budgets.
