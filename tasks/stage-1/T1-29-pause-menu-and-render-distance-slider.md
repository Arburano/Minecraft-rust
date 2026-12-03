# T1-29. Pause menu and render distance slider

- **Status:** done (2026-12-03, cloud; owner: a look on the laptop)
- **Depends on:** T1-13, T1-28
- **Owner:** agent (cloud)

## Goal

Owner request (2026-12-03): "make a menu when you press Escape, right now there is nothing" and "a render distance slider, as in the original game".

## Findings

- The pause screen existed since T1-13, but it did not show. The HUD and the pause screen are both `egui::CentralPanel`s drawn into the same root `Ui`. Since egui 0.37 (`run_ui`), a panel marks the space it was given as used, so the second panel got an empty rectangle and was clipped away. The screens opened from it (resource packs, shader pack) were hidden the same way. Esc grabbed and released the mouse, so the game looked paused with no menu.

## Deliverables

- `menu::layer`: each in-game layer (HUD, pause screen, screens over the game) draws into its own child `Ui` over the whole screen. Test `pause_screen_shows_over_the_hud`; `panels_drawn_into_one_ui_hide_the_second` keeps the failing case as the reference.
- The pause screen ("Game menu"): Back to game; Options… and Resource packs…; Shader pack… and Open to LAN (disabled: not yet); Save and quit to title. Esc on a screen opened from it goes one step back; Esc on the pause screen returns to the game.
- Options… opens the full settings screen over the paused game; Save/Cancel return to the pause screen.
- Render distance slider, 8–24 chunks in steps of one (`Settings::render_distance`, `None` = the quality profile's). Choosing a profile brings back its distance. Files saved before keep their profile's distance (tested).

## Out of scope / follow-up

- Changing the render distance in a running world: the loaded radius (client and embedded server view distance) is fixed when the world opens. The game shows a notice; the new distance applies on reopening.
- Past 24 chunks: the light indirection holds 64 columns each way. 32 chunks needs it at ≥ 80 columns and a check of the quad and light-block budgets (24 chunks already uses 4.1 M of 8 M quads).
