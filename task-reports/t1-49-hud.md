# T1-49 report: HUD

## What was done

- **`crates/client/src/textures.rs`:** `block_icon` and `ICON_SIZE`.
  - Isometric cube icons of 32 × 32 px from the 16 × 16 mip of the block textures in use, shaded like the terrain.
  - Blocks without collision get a flat sprite.
  - Test `block_icons_are_isometric_cubes_or_flat_sprites`.
- **`crates/client/src/menu.rs`:** `hud` takes a `HudView`.
  - Hotbar slots with icons, the selected block's name with a fade, shadowed text and an outlined crosshair.
  - A two-column debug screen with backgrounds; F1 hides the HUD.
  - The HUD tests use the new view. `menu_preview` adds the `hud` and `hud-debug` scenes with real icons.
- **`crates/client/src/app.rs`:**
  - icons as egui textures with nearest filtering, rebuilt when the textures change;
  - block display names;
  - the name fade timer;
  - F1;
  - the new debug text: block, chunk, facing, light, target.
- **`crates/client/src/session.rs`:** `light_at` and `yaw_pitch`.
- **`mods/core/data/lang/{en,uk}.toml`:** names of the 15 core blocks.
- **Docs and tasks:**
  - `client-menu-and-updater.md` ("HUD" and the translation list);
  - the task file and the `tasks/README.md` row;
  - the autopilot queue row.
- **Checks:**
  - clippy with `-D warnings` is clean for `client`;
  - `cargo test --release -p client` passes;
  - the preview was rendered on the cloud VM (lavapipe) in English and Ukrainian.

## What went wrong

- `Session::look` already existed (it turns the view), so the new getter is `yaw_pitch`.
- The first icon rule decided "not a cube" from the transparency of the top texture. It turned glass into a flat sprite. The rule now uses the block's collision: torch is `none`, glass is `full`.

## Issues encountered

- Checked only in the preview, not in the running game on a GPU.
- The grass block's top in the fallback textures looks like dirt with a green rim. The icon shows whatever the terrain uses for the top.
- No HUD scale yet; it belongs to the graphics settings (T1-48).
