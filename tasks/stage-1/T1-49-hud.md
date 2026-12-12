# T1-49. HUD

- **Status:** needs-owner (2026-12-05, cloud; owner: look check in the game)
- **Depends on:** T1-38, T1-40
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-05): "make a HUD". Before this task the HUD was a text line of block names, a thin crosshair and plain debug text.

## Deliverables

- **Hotbar:** slots with block icons made from the block textures in use (`textures::block_icon`): isometric cubes, or flat sprites for blocks without collision. Slot numbers and a frame on the selected slot.
- **Block name:** the selected block's name shows over the hotbar after a switch and fades out. Block names are in the string tables, English and Ukrainian.
- **Crosshair:** a dark outline under it.
- **Debug screen (F3):** two columns with backgrounds. New lines for the block, chunk, facing, light and targeted block (`Session::light_at`, `Session::yaw_pitch`).
- **F1:** hides the HUD.
- **Tests:**
  - `block_icons_are_isometric_cubes_or_flat_sprites`;
  - the HUD tests in `menu.rs` updated;
  - `menu_preview` draws the `hud` and `hud-debug` scenes.
- **Docs:** `client-menu-and-updater.md`, "HUD".

## Out of scope / follow-up

- HUD scale goes with the graphics settings (T1-48).
- Health, hunger and an inventory screen come with stage 4 gameplay.
