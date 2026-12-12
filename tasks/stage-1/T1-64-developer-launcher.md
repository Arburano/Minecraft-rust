# T1-64. Developer launcher: check for updates, pull and build, play

- **Status:** done (2026-12-07); ADR-0022 waits for the owner's acceptance
- **Depends on:** —
- **Owner:** agent (cloud)

## Goal

The owner stops updating and building the game by hand. One window with three buttons does it:
1. **Check for updates.**
2. **Download and build.**
3. **Play.**

Owner request (2026-12-07): "a launcher with a button to check for updates, it checks the repository and says whether there are updates, and a download button that downloads the update and builds the game, and then a button to start the game". Asked in-game menu or separate window, the owner chose **a separate window**.

## Deliverables

1. **ADR-0022 (Proposed).** A developer launcher next to ADR-0010's plan, until signed releases exist.
2. **`crates/launcher`.**
   - An egui window (`eframe`) and a command-line mode (`--check`, `--update`, `--play`).
   - **Check:** `git fetch`; the new commits on origin, newest first; local commits and local edits are reported.
   - **Download and build:** a fast-forward merge (refused with the reason on local edits or local commits), then `cargo build --release -p client` with the log streamed into the window.
   - **Install:** the binary, `mods/` and `builds/` are copied to `<data>/launcher/versions/<commit>/`, and `current.txt` names it; two versions are kept.
   - **Play:** starts the installed version.
   - Missing git or Rust is shown with the download links; clone the repository when the folder is empty.
   - No console windows for git and cargo on Windows.
3. **Tests** against temporary git repositories.
4. **Docs:** `client-menu-and-updater.md` ("Developer launcher"), `overview.md` crate table, ADR index.

## Acceptance

- `launcher --check` on a clone two commits behind lists both commits and exits with 10.
- `launcher --update` builds and installs a version.
- The window shows the state and the buttons (screenshot under Xvfb).
- `cargo test -p launcher` passes; clippy clean with `-D warnings`.
