# T1-64: Developer launcher — report

## What was done

- **ADR-0022 (Proposed).** A developer launcher window next to ADR-0010's plan, until signed releases exist. The owner chose a separate window over the game's menu: it works when the current build is broken, and the running game cannot replace its own binary.
- **`crates/launcher` (new, bin + lib).**
  - Library `lib.rs`:
    - `check`: `git fetch`, behind/ahead counts, new commits newest first, local edits.
    - `update`: fast-forward only; it refuses local edits and local commits.
    - `build`: `cargo build --release -p client`, every output line streamed to a callback.
    - `install`: copies the binary, `mods/` and `builds/` to `<data>/launcher/versions/<commit>/`, writes `current.txt` (write then rename), keeps two versions.
    - Also `play`, `clone_if_missing`, `missing_tools`, `launcher_changed`, and `Config` saved in `launcher.toml`.
    - On Windows, git and cargo run with `CREATE_NO_WINDOW`.
  - Window `main.rs` (eframe):
    - Repository and branch fields, the summary, and the list of new commits.
    - The three large buttons: Check for updates; Download and build (or Build); Play. Clone the repository when the folder is empty.
    - A live log. Work runs on a background thread and reports over a channel.
    - Command-line mode `--check` / `--update` / `--play`.
- **Workspace:** `eframe = 0.37` with only `wgpu`, `default_fonts`, `x11` and `wayland`. The lock file still has one egui (0.37.0) and one wgpu (30.0.2).
- **Docs:**
  - `client-menu-and-updater.md`: section "Developer launcher" (install once, buttons, installed versions, command line, self-update note, tests).
  - `overview.md`: crate table row.
  - `docs/README.md` and the ADR index.
- **Tests:** `crates/launcher/tests/git.rs`, 5 tests on temporary repositories (a bare origin, the player's clone, a publisher clone):
  - new commits are seen and fast-forwarded;
  - local edits and local commits are refused without changing anything;
  - a missing repository gives a clear error;
  - an install is self-contained and keeps two versions;
  - the settings round-trip.
  - All pass.
- **By hand** (cloud VM, 4 vCPU; VM numbers, one run each):
  - `launcher --check` on this repository: "No new commits, but 0df44862 is not built yet", exit 10.
  - `launcher --update`: built the client in release in 2 min 12 s (incremental, most crates already built) and installed `versions/0df4486…/{client, mods, builds}`. `--check` then gave "Up to date", exit 0.
  - A clone reset two commits back: `--check` listed both commits, exit 10.
  - The window under Xvfb (software rendering): it opened, checked on start, and showed "2 update(s) available", the commits and the buttons.
- **Windows:** `cargo check --target x86_64-pc-windows-gnu -p launcher` passes, so the `CREATE_NO_WINDOW` and `windows_subsystem` code compiles. It was not run on Windows.
- `cargo clippy -p launcher --all-targets` is clean with `-D warnings`.

## What went wrong

- **Local edits were misread.** `git status --porcelain` lines start with a space, and trimming the whole output cut the first file name ("EADME"). Fixed: only the end of git's output is trimmed. The test caught it.
- **egui 0.37 renamed `Panel::show_inside` to `show`.** The deprecation was an error under `-D warnings`; fixed.
- **The "▶" in the Play button had no glyph** in egui's default fonts and drew as a box (seen on the screenshot). It is now the plain word.

## Issues encountered

- **ADR-0022 is Proposed.** It changes ADR-0010's "There is no separate launcher" for development only; the owner accepts or rejects it.
- **The Download and build button was not clicked in the window.** The cloud VM has no input tool for Xvfb. The button calls the same `update_and_build` that `--update` ran end to end.
- **The player's PC needs git and Rust.** The first build takes several minutes. Prebuilt binaries from CI would avoid both, but publishing binaries waits for the lawyer (`docs/legal.md`, T0-10).
- **The launcher cannot update itself.** After commits that touch `crates/launcher`, the log asks the player to run `cargo install --path crates/launcher` again.
- **No console for command-line mode on Windows.** Release builds use the Windows GUI subsystem, so `--check` there prints nothing (the exit code still works). Use the window on Windows.
