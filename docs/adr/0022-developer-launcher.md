# 0022. A developer launcher window until signed releases exist

Status: Proposed (2026-12-07; owner asked for it, the owner accepts or rejects this ADR)

## Context

ADR-0010 says: "There is no separate launcher". The client's menu does everything, and a tiny `updater` installs signed binary deltas. That updater needs signed releases, and there are none: per `docs/legal.md` nothing is published before the lawyer's answer (T0-10). So `crates/updater` is still a skeleton.

Meanwhile the owner plays the game from the git repository. Every update is by hand: pull the branch, run `cargo build --release`, start the binary. The owner asked (2026-12-07) for one window with three buttons:

1. **Check for updates** — says whether the branch has new commits.
2. **Download and build** — pulls them and builds the game.
3. **Play** — starts it.

Asked whether this should live in the game's menu or in a separate window, the owner chose **a separate window**. Reasons:

- It works when the current build does not start, or does not compile.
- The game binary cannot replace itself while it runs (on Windows its file is locked).

## Decision

1. **A developer launcher crate (`crates/launcher`).**
   - It is a small egui window (via `eframe`, the same egui and wgpu versions as the client) with the three buttons, the list of new commits and a build log.
   - It also has a command-line mode (`--check`, `--update`, `--play`) for scripts.
2. **It builds from source on the player's PC.**
   - Steps: `git fetch`, a **fast-forward only** merge, then `cargo build --release -p client`.
   - It never makes a merge commit. It never touches local edits or local commits; when either is present, it refuses to update and says why.
   - It needs git and Rust installed. Nothing is downloaded but the repository, and **no binary is published** (`docs/legal.md`).
3. **The game runs from an installed copy, never from `target/`.**
   - After a build, the binary and the `mods` and `builds` folders are copied to `<data>/launcher/versions/<commit>/`, and `current.txt` names that version.
   - The client already finds `mods` and `builds` next to its binary (`world::modset::locate`), so a version is self-contained.
   - Two versions are kept: the current one and the one before. A failed build leaves the last good version in place.
   - This is ADR-0010's version-folder layout, filled by a local build instead of a signed download.
4. **Scope.**
   - This is a **development tool**, for the owner and testers while the game is built from source.
   - ADR-0010 stays the plan for players: menu in the game, a tiny signed updater.
   - When signed releases exist, this launcher is retired or becomes a thin front for the updater. That is a later ADR.

## Consequences

- One more binary and one new dependency, `eframe`. It is a thin window loop over egui-winit and egui-wgpu, which the workspace already uses, so the lock file has no second egui or wgpu.
- The player needs git and Rust; the first build takes minutes, later ones less. The window says what is missing and where to get it.
- The launcher cannot update itself while it runs. When new commits change `crates/launcher`, it tells the player to reinstall it (`cargo install --path crates/launcher`).

## Alternatives considered

- **Updates from the game's own menu** (ADR-0010 as written). Rejected by the owner for now: it cannot help when the build is broken, and the running binary cannot replace itself.
- **Prebuilt binaries from CI** (GitHub Releases). No build on the PC, but this publishes binaries before the lawyer's answer (`docs/legal.md`). Revisit after T0-10.
- **A script** (`.bat`/`.sh`). Smaller, but it gives no "is there an update?" answer before pulling, no window, and is different per OS.

## References

ADR-0010; `docs/architecture/client-menu-and-updater.md` ("Developer launcher"); `docs/legal.md`; task T1-64.
