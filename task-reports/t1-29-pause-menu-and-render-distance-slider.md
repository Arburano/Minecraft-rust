# T1-29. Pause menu and render distance slider

## What was done

- Found why Esc showed nothing: the HUD and the pause screen were both `egui::CentralPanel`s drawn into the same root `Ui`. In egui 0.37 a panel uses up the space it is given, so the pause panel got an empty rectangle and was clipped. The pack screens opened from the pause screen were hidden the same way.
- `menu::layer` gives each in-game layer its own child `Ui` over the whole screen (`crates/client/src/menu.rs`, `app.rs`).
- The pause screen ("Game menu"): Back to game, Options…, Resource packs…, Shader pack…, Open to LAN (disabled), Save and quit to title. Options… opens the settings over the paused game. Esc steps back from a sub-screen and resumes from the pause screen.
- Render distance slider 8–24 chunks, step 1: `Settings::render_distance` (`Option<u32>`, `None` = the profile's), `Settings::render()`; `MIN_RENDER_DISTANCE` in `render::terrain::profiles`. Choosing a quality profile resets the slider to the profile's distance. The bench routes clear it.
- Tests: `menu::tests::pause_screen_shows_over_the_hud`, `menu::tests::panels_drawn_into_one_ui_hide_the_second` (the old drawing, as the reference: the pause buttons are not visible), `settings::tests::slider_overrides_the_profile_distance_within_bounds`. `cargo test -p client -p render` and `cargo clippy -p client -p render --all-targets` with `-D warnings` passed on the cloud VM.
- T1-26: analysis of the owner's 2026-12-01 walk run and the next laptop step (an A/B run with `worker_threads = 3`).

## What went wrong

- The first headless egui test panicked on dropping `FullOutput` (a debug assertion on unapplied texture deltas); the test now clears them.

## Issues encountered

- A new render distance applies when the world is reopened (the game shows a notice): the client's and the embedded server's radius are fixed when the world opens. Changing it live is a follow-up.
- Past 24 chunks needs a bigger light indirection (64 → ≥ 80 columns) and a check of the quad and light-block budgets; not done.
- Not checked in a real window here (no GPU on the VM); the owner's laptop look is pending.
