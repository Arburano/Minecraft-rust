# T1-48 report: graphics settings for weak PCs

## What was done

- **Pages** (`crates/client/src/menu.rs`):
  - The settings tabs are now Graphics, Advanced graphics, GPU, Controls, Resource packs, Shaders, World and textures. A search field sits above them.
  - Graphics (simple page): "Quality & performance" (preset, render distance, far view) and "Display" (max framerate, vsync, fullscreen, GUI scale, HUD scale, brightness, field of view, FPS counter).
  - Advanced graphics: smooth lighting, ambient occlusion, fog, loading time per frame, worker threads. Each option has a cost label (no / low / medium / high cost) and a one-line note.
  - GPU: the graphics API and adapter, moved from the old Display tab.
  - Options are drawn by one `Menu::option` function from a table of entries (`ENTRIES`: option, tab, name, note, cost). The page and the search share that table.
- **Search:** matches every word of the query against the name and the note, in the menu language, ignoring letter case. Graphics options are drawn in the results with their tab name. Settings on other tabs (mouse, packs, language, autosave, own textures) show as buttons that open their tab.
- **Presets** (`client::settings::GraphicsPreset`): Weak PC, Low, Medium, High, Ultra.
  - Each sets the quality profile, far view and loading time, and gives render distance, smooth lighting and AO back to the profile.
  - Weak PC also turns the shader pack off, since shadows and TAA come from packs.
  - The defaults are the Medium preset. Settings that match no preset show "Custom".
- **New settings** (`settings.rs`, saved in `settings.toml`; old files load with defaults): `ambient_occlusion`, `fog`, `brightness`, `fullscreen`, `gui_scale`, `hud_scale`, `load_budget_ms`. All of them apply while the screen is open (`with_live`).
- **Engine:**
  - `render`:
    - `TerrainRenderer::set_ambient_occlusion` and `set_brightness`; `camera.fog.z` is now a flag set (1 smooth light, 2 AO) and `camera.fog.w` is the brightness;
    - the terrain shader takes the smooth light and the AO separately and lifts dark levels by the brightness;
    - `RenderSettings` gains `ambient_occlusion`, `fog` and `brightness`.
  - `client`:
    - `Loader::set_tick_budget` and `Session::set_load_budget_ms`;
    - fog off moves the fog past everything drawn, with and without the far view;
    - borderless fullscreen through winit, and F11 anywhere;
    - GUI scale through the egui zoom factor, applied when the slider is let go;
    - `HudView::scale` sizes the crosshair, hotbar, name and status line.
- **Strings:** English and Ukrainian.
- **Tests:**
  - `presets_set_quality_and_custom_is_detected`;
  - `search_finds_options_by_name_and_note_in_the_menu_language`, which also checks every entry's strings exist;
  - `smooth_light_has_its_own_golden_images` sets AO together with smooth light, and the golden images are unchanged;
  - `menu_preview` scenes `settings-advanced`, `settings-gpu`, `settings-search`, `hud-large`. They were rendered in English and Ukrainian and looked at: no text overflow on the 780 × 460 box; the Ukrainian notes fit in one or two lines.
- **Checks:**
  - `cargo fmt --all`;
  - `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --release`;
  - `cargo test -p client --release`;
  - `cargo test -p render --release --test reference_scene` (13 passed, lavapipe).
- **Docs:** `client-menu-and-updater.md` (settings list, HUD scale, new "Graphics settings" section with the preset table) and `lighting.md` (the AO switch and brightness).
- No benchmark: the task has no performance target. The cost labels are judgments from the passes each option touches, not measurements.

## What went wrong

- The first note on the advanced page said shadows and anti-aliasing were missing from the engine. The reference scene tests showed that shader packs already provide them (`[shadow]`, TAA). The note was corrected, and Weak PC now turns the shader pack off.
- The first test run was started before that change and compiled part of it in a later step. The settings and menu tests were run again after it.

## Issues encountered

- **No switch yet** for features the engine does not have: clouds, weather, dynamic (held-item) light, resolution scale, a per-frame GPU mesh upload budget. The advanced page says so in one line. Each feature should add its entry to `ENTRIES` with a cost.
- **Shadows off while keeping a pack** needs a pack-level switch in the render graph. Today the only way is to turn the pack off.
- **Owner checks (laptop):**
  - the look and the cost of each option;
  - fullscreen and F11 on Windows;
  - GUI scale with a real DPI;
  - whether the preset values (far view per preset, 1 ms of loading on Weak PC) feel right on a weak machine.
- The scheduled 14:05 UTC session for this task was disabled, because the owner asked for it to run in this session instead.
