# T1-30. Live render distance and the new settings screen

- **Status:** done (2026-12-03, cloud; owner: a look and a play on the laptop)
- **Depends on:** T1-29, T1-28
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-03): "make the render distance change at once, without reopening the world"; "make the menu like on the screenshot: render distance, LOD distance, choice of shaders and resource packs, and the frame rate".

## Deliverables

- **Per-player streamed radius.** Protocol version 8: `ClientEvent::ViewDistance { columns }` (the client's render distance + 2). The server keeps a `view` per player, within its own view distance; streaming, forgetting and the column cache follow it. A travel keeps it (clamped to the new world's view). Test `server/tests/view_distance.rs`: view 3 → exactly 7 × 7 columns; 100 → clamped to the world's 8 (17 × 17); 2 → only columns within 2 + margin stay.
- **Client.** `Session::set_render_distance` changes the loader radius, the far view's inner edge and asks the server; `Session::render_distance`/`max_render_distance`. The embedded server starts with the largest view (24 + 2), so single-player can go up to 24 at any time. The renderer's fog follows what the session loads.
- **Settings screen** (`menu.rs`): a box with tabs on the left (Graphics, Display, Controls, Resource packs, Shaders, World and textures) and Open data folder / Reset settings / Back, sliders as "Name: value" over a full-width bar:
  - render distance 8–24 in steps of 1, applied when the slider is let go;
  - far view (LOD) off / 32–256 in steps of 32;
  - max framerate 10–250 in steps of 10, then unlimited (`Settings::max_fps`, 0 = unlimited); vsync (`Settings::vsync`, the surface is reconfigured at once); FPS counter (`Settings::show_fps`);
  - the resource pack and shader pack lists moved into tabs (the separate pack screens are gone).
  - What can apply at once does (`Settings::with_live`, `MenuAction::PreviewSettings`); packs apply on Back, which also saves.
- **Pause screen:** a small dark box: Back to game, Settings, Resource packs, Shaders, Save and quit to title. Settings open over the game; Esc returns to the pause screen and saves.
- **Frame rate cap:** `about_to_wait` waits until the next frame is due (`ControlFlow::WaitUntil`); bench runs are never capped.
- Tests: `settings_over_the_game_show_their_tabs_and_preview_changes`, `pause_screen_shows_over_the_hud`, `slider_overrides_the_profile_distance_within_bounds` (live part); `menu_preview` (ignored) draws the screens to PNGs.

## Out of scope / follow-up

- A remote server streams at most its own view distance; the slider goes higher, but the session loads only what the server allows.
- Over 24 chunks: see T1-29.
- Localization of the menu (the screenshot's menu is in Russian; ours is English for now).
