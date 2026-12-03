# T1-30. Live render distance and the new settings screen

## What was done

- Protocol version 8: `ClientEvent::ViewDistance { columns }`; golden header refreshed; `networking-protocol.md` updated.
- Server (`region.rs`, `game.rs`, `conn.rs`, `node.rs`): a streamed radius per player (`Player::view`), within the world's view; streaming, forgetting and the cache eviction follow it; kept across travels. New test `crates/server/tests/view_distance.rs`.
- Client: `Loader::set_radius`, `FarView::set_inner`, `Session::set_render_distance` / `render_distance` / `max_render_distance`; the session asks the server for its radius when it starts. The embedded server starts with the largest view (26 columns) so single-player can change the distance up to 24 at any time.
- Settings: `max_fps`, `vsync`, `show_fps`; `Settings::with_live` (what applies at once) and `Settings::reset`.
- Menu (`menu.rs`): tabbed settings box (Graphics, Display, Controls, Resource packs, Shaders, World and textures; Open data folder, Reset settings, Back), "Name: value" sliders; the separate pack screens became tabs; new pause screen; settings over the game keep the world visible. App (`app.rs`): `apply_settings` (render distance, far view, vsync at once; packs on Back), frame rate cap in `about_to_wait`, FPS counter in the HUD.
- Docs: `client-menu-and-updater.md` (screens), `meshing-and-rendering.md` (profiles and the slider).
- Checks on the cloud VM: `cargo clippy -p client -p server -p protocol -p render --all-targets` with `-D warnings`, and `cargo test` of the same crates passed. The screens were drawn to PNGs with `menu_preview` on software Vulkan (lavapipe) and looked at; not yet seen in the game window on real hardware.

## What went wrong

- The first PNG showed the pause box stretched to the screen width and the settings tab drawn left to right (the scroll area inherited the horizontal layout); fixed with a fixed box width and a top-down layout inside the scroll area.
- A test string was not updated because `cargo fmt` had re-wrapped the line before the replacement; fixed by hand.
- The VM had no Vulkan driver; installed `mesa-vulkan-drivers` for the preview (not a project dependency).

## Issues encountered

- The frame rate cap is not measured yet (how precise `WaitUntil` is on Windows); the laptop look decides.
- A remote server limits the render distance to its own view distance − 2.
- The menu is English only; localization is not started.
