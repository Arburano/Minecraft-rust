# T1-48. Graphics settings for weak PCs: simple and advanced pages

- **Status:** needs-owner (2026-12-05, cloud; owner: look check in the game and on a weak PC)
- **Depends on:** T1-36 (smooth lighting option), T1-49 (HUD scale)
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-05, with screenshots of another client's settings as a reference): settings that let a weak PC turn off everything optional, on a simple page with presets and an advanced page where each costly feature has a cost label and a one-line note, plus a settings search. The look and the texts are our own.

## Deliverables

- **Simple page (Graphics):**
  - "Quality & performance": a preset (Weak PC / Low / Medium / High / Ultra, "Custom" when the settings match none), render distance and far view.
  - Display: max framerate, vsync, fullscreen (also F11), GUI scale, HUD scale, brightness, field of view, FPS counter.
- **Advanced page (Advanced graphics):** smooth lighting, ambient occlusion (its own switch now), fog, loading time per frame, worker threads. Each has a cost label (no / low / medium / high cost) and a note.
- **GPU page:** the graphics API and adapter choice moved from the old Display tab.
- **Search:** a field above the tabs; it matches names and notes in the menu language; graphics options are drawn in the results, settings on other tabs show as buttons to open them.
- **Presets:** `client::settings::GraphicsPreset`; Weak PC = Low profile, no far view, no shader pack, 1 ms of loading per frame.
- **Engine:**
  - `TerrainRenderer::set_ambient_occlusion` and `set_brightness` (flags and brightness in `camera.fog.z` / `.w`);
  - `RenderSettings` gains `ambient_occlusion`, `fog` and `brightness`;
  - `Loader::set_tick_budget` / `Session::set_load_budget_ms`;
  - HUD scale in `HudView::scale`; GUI scale through the egui zoom factor; borderless fullscreen through winit.
- **Strings:** English and Ukrainian.
- **Tests:**
  - `presets_set_quality_and_custom_is_detected`;
  - `smooth_light_has_its_own_golden_images` now switches AO on with smooth light;
  - `menu_preview` scenes `settings-advanced`, `settings-gpu`, `settings-search`, `hud-large`.
- **Docs:** `client-menu-and-updater.md` ("Graphics settings"), `lighting.md`.

## Out of scope / follow-up

- Switches for features the engine does not have yet: clouds, weather, dynamic (held-item) light, resolution scale, a per-frame GPU mesh upload budget. Each gets its switch and cost label when it lands.
- Shadows and anti-aliasing come from shader packs. A "shadows off" switch that keeps the rest of a pack would need a pack-level option (render graph); for now Weak PC turns the pack off.
- Cost labels are judgments, not measurements. Measuring each option's frame cost on the owner's laptop would make them exact.
