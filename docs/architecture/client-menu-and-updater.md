# In-game launcher menu and updater

Crates: `client` (the in-game menu), `updater` (separate binary), `launcher` (developer launcher, see the last section). ADR: 0010, 0022 (Proposed). Updater: T3-08.

Decision: there is no separate launcher (Tauri etc.). The game's main menu acts as the launcher, and a tiny updater updates files and starts the game. Target: from click to menu ≤ 5 s.

## Launch process

```text
shortcut ─► updater
          ├─ check the version manifest (signed with ed25519)
          ├─ update available? download binary deltas (zstd --patch-from), verify SHA-256
          ├─ atomically replace the version directory; on error, roll back to the previous one
          └─ start client with the --launched-by-updater flag
client
          ├─ the window opens immediately (before assets load), menu on egui over wgpu
          ├─ in the background: login check (refresh token), assets, shader cache
          └─ "Play" → pick server / world → mod sync (mod sync screen, T3-07) → login
```

Why the updater is separate: a running binary cannot reliably replace itself (especially on Windows), and a crash in the middle of an update must not leave the game broken.

## Updater

- Minimal size: no GUI framework (console window or the OS's native progress bar), no async runtime if possible.
- On-disk layout:

```text
<install>/updater(.exe)
<install>/versions/<version>/client(.exe), mods/, builds/
<install>/state.json                          (current and previous version; replaced atomically)
<install>/updater.toml                        (optional: channel, source)
<data>/cache/assets/   <data>/cache/mods/   <data>/cache/shaders/   <data>/cache/lod/
```

- Channels: stable / beta. Rollback: the previous version directory is kept until the next successful launch.
- The updater also updates itself: the new updater version is placed alongside and swapped in on the next launch.

### Release format (T3-08)

A release root is a static folder (any HTTPS host, or a directory):

```text
<channel>/manifest.json        version, serial, per platform: files with size, SHA-256, download, deltas
<channel>/manifest.json.sig    ed25519 signature (hex) of the manifest's exact bytes
files/<sha256>.zst             whole files, zstd
deltas/<from>-<to>.zst         zstd --patch-from deltas
```

- **Trust:** the public key is built into the updater (`UPDATER_PUBLIC_KEY`, with `UPDATER_BASE_URL` as the default address). Nothing in the manifest is read before the signature holds; every download and every installed file is checked against it; paths, names and sizes are validated. A build without a key never updates.
- **Replay:** the manifest's `serial` grows with every publication; an older one than already seen on the channel is refused. To withdraw a release, publish the older version again (new serial).
- **Download:** a file that did not change is copied from the current version; else a delta is used if there is one for the local content; else, or when the delta fails, the whole file. Plain HTTP is accepted for loopback only.
- **Switch:** the version is assembled in `versions/<version>.partial`, renamed, and only then named in `state.json`. Interrupted anywhere, the old version still starts.
- **Rollback:** a new version is unconfirmed until the client, started with `--launched-by-updater`, creates the file named by `VOXEL_UPDATER_READY_FILE` at its first menu frame. If it exits with an error before that, the previous version becomes current, the new one is recorded as failed and is not installed again. A clean exit or no answer within 120 s changes nothing.
- **Self-update:** `updater.new` is checked against the hash from the signed manifest and swapped in at the next start (Windows: the running file is renamed to `.old` first).

### Publishing (owner)

`make-release` (in `crates/updater`) makes the key and the release folder. It uploads nothing, and nothing is published before T0-10.

```bash
cargo run -p updater --bin make-release -- keygen --out <dir outside the repository>/release.key   # prints the public key
UPDATER_PUBLIC_KEY=<public key> UPDATER_BASE_URL=https://<host>/<path> cargo build --profile dist -p updater
cargo run -p updater --bin make-release -- publish --key <release.key> --version 0.1.0 --channel stable \
    --input <folder with client, mods/, builds/> --previous <the last version's folder> \
    --updater <updater binary> --out <release root>
```

Run `publish` once per platform into the same `--out` with the same version (`--platform` defaults to this machine's). Keep the previous manifest in `--out`, so the serial grows. Upload `files/` and `deltas/` first, then the channel folder.

**Not covered:** code signing of the executables, a first-install package or shortcut, and key rotation (a new key needs a new updater, shipped under the old key first).

## Menu (in the client)

Screens: login (Microsoft), server list, single-player, mod profiles, settings (quality profile, render distance ≥ 8), mod catalog, about.

Menu responsibilities (formerly the launcher's responsibilities):

1. Login and session refresh — [auth-and-assets.md](auth-and-assets.md).
2. Mojang assets and conversion — same place.
3. Mod sync for the server: the server sends a manifest (mods, versions, SHA-256, signatures); the menu downloads what is missing into a content-addressed cache and verifies signatures.
4. Crash reports — only with the player's consent.

## Fast start (≤ 5 s to menu)

- The window and menu are shown before the world loads; heavy assets load lazily (PRD §14, No. 3, No. 9).
- Compiled shader/pipeline cache of wgpu on disk.
- Assets are converted once after download, then read via mmap (`rkyv`).
- Registries are loaded fully (kilobytes); models/sounds on demand with a placeholder so there is no freeze.

## Tests

- Network drop in the middle of an update → the game starts on the old version.
- Forged manifest (wrong signature) → the update is rejected.
- Cold start to menu on the reference laptop ≤ 5 s.

## Implementation (T1-13)

- **`client` binary:**
  - winit 0.30 window;
  - wgpu surface; the adapter comes from `render::selection::select_for_surface`, which uses the same attempt order as T1-05 over one instance with every backend, so a Vulkan with no adapters falls back to DX12/GL;
  - egui 0.37 (with `default_fonts`, credited in `THIRD_PARTY.md`) through egui-wgpu.
  
  The menu appears before anything else loads; a world loads only after "Play".
- **Screens:**
  - title: the offline name field (required while Microsoft login is not available, T0-10), single-player, multiplayer (T2-08), settings, about, quit;
  - world list: play, delete with confirmation, create with a name and a seed (a number is used as is, text is hashed, empty is random);
  - settings (T1-30, pages reworked in T1-48, see "Graphics settings" below): one box with a search field and tabs on the left (Graphics, Advanced graphics, GPU, Controls, Resource packs, Shaders, World and textures) and Open data folder, Reset settings and Back below them; each setting is "Name: value" over a slider:
    - Graphics: the preset, render distance 8–32 chunks in steps of 1, far view (LOD) off or 32–1024 chunks in steps of 32 (T1-31), then the display options;
    - display options (on the Graphics page since T1-48): max framerate 10–250 in steps of 10 or unlimited (the cap sleeps with the high-resolution timer, then yields for the last 0.5 ms: winit's timed wait woke on the ≈ 15.6 ms Windows timer tick and capped every setting at ≈ 60 FPS, T1-31; with vsync on, the display's refresh caps it too; T1-33: vsync uses Mailbox where the surface offers it, with the cap at the monitor's refresh rate, because FIFO through the integrated GPU of a switchable-graphics laptop paced a GTX 1660 Ti at 30 FPS on a 60 Hz display), vsync, fullscreen, GUI and HUD scale, brightness, FOV, FPS counter;
    - GPU: graphics API, GPU class and a GPU list (the GPUs found at startup; T1-32), all after a restart; below them the GPU in use and why any other was not used;
    - Controls: mouse sensitivity and the key list; Resource packs and Shaders: the pack lists; World and textures: autosave, own textures;
    - what can apply at once does so while the screen is open, in a running world too (render distance on slider release, far view, framerate, vsync, FOV, mouse); packs apply on Back; Back saves `settings.toml`;
  - pause screen (Esc in a world): Back to game, Settings, Resource packs, Shaders, Save and quit to title. The settings open over the game, which stays visible; Esc there goes back to the pause screen;
  - about: the `docs/legal.md` rule 4 notice, which is also on the title screen.
- **Settings** live in `<data>/settings.toml`. The data folder is per user: `%APPDATA%\voxel-engine`, `~/Library/Application Support/voxel-engine` or `$XDG_DATA_HOME/voxel-engine`, or `--data-dir`. A damaged file falls back to the defaults with a message.
- **Worlds** live in `<data>/worlds/<folder>/`. `world.toml` holds the name, seed, generator mode and player state; the T1-02 store (`world.redb` + `region/`) holds the edited columns.
- **`client::session::Session`** is the single-player world without a window:
  - streaming through the T1-10 loader, with saved columns read from the store instead of generated;
  - a 20 TPS player tick (T1-12 physics) with render interpolation;
  - dig and place;
  - deferred relight, capped at 2 sections per frame;
  - saving: edited columns when they are unloaded, every `autosave_seconds`, and on quit. Unedited columns are regenerated, which is deterministic. Saved columns are relit on load, because the light computed from blocks is exact.
- **In game:**
  - WASD, Space (jump / swim up / fly up; double-tap toggles flight), Ctrl (sprint), Shift (fly down), mouse look with the cursor grabbed;
  - holding the left button digs: the block breaks after `1.5 s × hardness` (open question 24; no hardness breaks at once, then one block per 0.25 s while held; `client::digging`, T1-38); right click places the selected block;
  - the targeted block has a thin dark outline (`render::outline`, T1-38);
  - 1–9 and the mouse wheel pick from the hotbar; while flying the wheel sets the fly speed instead, shown above the hotbar; F3 shows the debug screen; F1 hides the HUD;
  - inventory and game modes (T1-58, [inventory.md](inventory.md)): E opens the inventory (36 slots, hotbar at the bottom; in creative also the catalog of every item with a search box); middle click picks the targeted block into the hotbar; holding F4 opens the game mode switcher, F5, the wheel or a click moves to the next mode, releasing F4 switches. Flight (double-tap Space) only works in creative; the hotbar shows item counts;
  - Esc pauses ("Back to game", "Save and quit to title"), and losing focus pauses too.
  
  Rendering is the T1-11 terrain renderer with cave culling and the profile's distance and fog.
- **Tools:**
  - `--measure-startup` prints the time from process start to the first menu frame and exits (`scripts/cold_start.sh` / `.ps1` run it 3 times);
  - `--autoplay <world>` opens a world directly;
  - `--screenshot file.bmp:N` saves frame N (in a world, once it is playable) and exits. The last two are used for checks in the cloud under Xvfb with software Vulkan.


## Multiplayer and the embedded server (T2-08)

- **Multiplayer screen:** direct connect (`host`, `host:port`, `[v6]:port`; port 47777 by default; host names are resolved), a saved server list (name + address, kept in `settings.toml` as `servers`; add, join, remove), and **On this network**: servers heard on the LAN while the screen is open (joinable if they speak this build's protocol, otherwise marked "other game version"). Offline mode only, so only LAN and private servers (legal.md rule 7). `--connect HOST:PORT` still joins at start.
- **LAN discovery:** an offline server bound to a private (RFC 1918 / IPv6 ULA), non-loopback address broadcasts `VXEN-LAN <protocol> <port> <name>` to UDP port 47778 every 2 s (`protocol::lan`); the client listens on that port only while the multiplayer screen is open and accepts announcements only from private, link-local or loopback senders. Servers on loopback, public or online servers never announce. A dedicated server on a LAN: `server --offline --bind 192.168.x.y`.
- **Single-player is a client of an embedded server:** `Session::open` starts `server::Server` in the same process (offline, `127.0.0.1:<free port>`, view distance = render distance + 2, simulation distance ≤ 8, the settings' worker threads for generation, 2 region threads, no LAN announcement) and joins it like any server, with the offline name as the player. One code path for both modes: prediction, reconciliation, edits, saving and streaming are the multiplayer ones. The transport is QUIC over loopback rather than an in-memory channel (same code, no special case; loopback latency is well under a tick).
- **Saving:** the server saves edited columns when they leave every territory, every 30 s (autosave) and on shutdown, and the player on leaving (after applying the intents it already sent) and in the autosave; `world.toml` keeps the menu's view (name, seed, last played, player). Closing a world waits (≤ 2 s) until the server has applied the last intents and answered the pending edits, then stops the embedded server.
- **The client does not depend on the server's code (T2-11).** What both ends must compute identically (intent ↔ physics input, state hash, corrections, entity deltas) is in the `netcode` crate. The embedded server is the cargo feature `singleplayer` of the client (on by default, `client::embedded`): a client built with `--no-default-features` has no server code at all (CI checks the dependency tree), shows no "Single-player" button and only joins servers. Players can still play with each other through a dedicated server (`server --offline --bind <LAN address>` on the LAN; online servers with stage 3); hosting a running single-player world for friends ("Open to LAN") is a separate follow-up.
- **Old saves:** worlds from stage 1 keep the player only in `world.toml`; on first open it is copied to `players/<player id>.toml`, and the seed from `world.toml` is given to the server, which writes `server.toml`. Columns use the same T1-02 store. Tested (`crates/client/tests/session.rs`, `stage_1_saves_open_on_the_embedded_server`).

## Menu languages (T1-40)

- **String tables** are mod data: `data/lang/<code>.toml`, a flat TOML table of `"key" = "text"` (`client::i18n`). The `core` mod ships `en` and `uk`. Keys are dotted ids (`menu.settings`, `settings.render_distance`); `{0}`, `{1}`, … are arguments, and a table may place them in any order (`Strings::fmt`).
- **Lookup:** the chosen language, then English, then the key itself, so a missing string shows its key instead of failing. A test keeps `en.toml` and `uk.toml` on the same keys.
- **Choice:** `settings.toml` → `language` (default `"en"`; older files load as English). Settings → "World and textures" → Language lists the codes that have a `lang/*.toml` next to the English table; the menu switches when the settings are saved (Back).
- **What is translated:** every menu screen, the pause screen, the settings, the HUD's loading and flying notices, block names (`block.<mod>.<block>`; a missing key shows the id with spaces and capitals). Not translated: the legal notice (`docs/legal.md` rule 4 fixes its text), the build's title, the F3 debug overlay (for developers), and error texts from lower crates.
- For now the last mod in load order that has a language's file provides the whole table (`ModSet::find`); merging tables across mods is a follow-up.

## HUD (T1-49)

- **Hotbar:** 9 slots of 40 points at the bottom center, dark translucent backgrounds, slot numbers, a white frame on the selected slot.
- **Block icons** (`textures::block_icon`): made from the block textures in use, so packs and the player's own installation show their own look.
  - A full block is an isometric cube: top, south and east faces, shaded 1.0 / 0.8 / 0.6 like the terrain.
  - A block without collision (a torch) is its side texture, drawn flat.
  - The icons are rebuilt when the textures change and drawn with nearest filtering.
- **Selected block's name:** shown over the hotbar for 2 s after a switch, then faded out in 0.5 s. Names come from the string tables.
- **Text:** the status line (notices, flying, loading terrain) is above the name. All HUD text has a one-pixel shadow.
- **Crosshair:** white over a dark outline, readable on snow and sky.
- **Debug screen (F3):**
  - Left column: FPS, position, block, chunk and column, facing with yaw and pitch, block and sky light at the feet, the targeted block, then loading, far-view and network numbers.
  - Right column: GPU, textures and graph stage times.
  - Each line has a translucent dark background. The FPS counter moves into it.
- **F1** hides everything but the loading message.
- **Preview:** the `menu_preview` test draws the scenes `hud` and `hud-debug` with real icons.
- **Scale:** HUD scale (0.5–2×, T1-48) sizes the crosshair, hotbar, name and status line; the FPS counter and F3 follow the GUI scale only.
- **Not done yet:** health, hunger and an inventory (stage 4 gameplay).

## Graphics settings (T1-48)

- **Graphics page (simple):**
  - "Quality & performance": the preset, render distance and far view.
  - Display: max framerate, vsync, fullscreen (borderless; F11 switches it anywhere), GUI scale (0.5–2×, egui zoom, applied when the slider is let go), HUD scale, brightness, field of view, FPS counter.
- **Presets** (`client::settings::GraphicsPreset`): Weak PC, Low, Medium, High, Ultra. A preset sets the quality profile, far view and loading time, and gives render distance, smooth lighting and ambient occlusion back to the profile:

  | Preset | Profile | Far view | Loading per frame | Other |
  | --- | --- | --- | --- | --- |
  | Weak PC | Low (8 chunks, no smooth light, no AO) | off | 1 ms | shader pack off |
  | Low | Low | 64 chunks | 2 ms | |
  | Medium | Default (12 chunks) | 128 chunks | 2 ms | the game's defaults |
  | High | High (16 chunks) | 256 chunks | 2 ms | |
  | Ultra | Ultra (24 chunks) | 512 chunks | 2 ms | |

  Display options are not part of a preset. Settings that match no preset show as "Custom".
- **Advanced graphics page:** smooth lighting, ambient occlusion (a switch of its own; flag 2 of `camera.fog.z`), screen-space ambient occlusion (T1-63: off / low / medium / high, default off and off in every preset until the look check; `render-graph.md`; a test-mode scenario sets it with `ssao`), fog (off: the fog starts past everything drawn), translucent water (T1-50: off draws the translucent layer solid with `fs_translucent`, no blending and no back-to-front sort; Weak PC turns it off), texture filtering (T1-50: on blends the block textures' mip levels by distance, off clamps the block sampler to the full-size level, `TerrainRenderer::set_mipmaps` rebuilds the sampler and bind group 0 only on a change; follows the quality profile until changed: off on Low and Weak PC), loading time per frame (0.5–8 ms of main-thread loading per tick, `Loader::set_tick_budget`), chunk uploads per frame (T1-50: 0–16 MiB, 0 = no limit, default 4, Weak PC 1; `Session::set_upload_budget`: light sections, then mesh batches, nearest the player first, the rest carried to the next frame; the nearest batch and removals always go), voxel far view (T1-59: the squares around the player are drawn from voxel sections over the height tiles; off asks for no section and shows the tiles everywhere, and a single-player world then does not generate the rings ahead — the embedded server learns the switch when the world is opened; on by default, Weak PC turns it off; a test-mode scenario sets it with `voxel_lod`), worker threads (automatic or 1…cores; applies when a world is opened). Each option shows a cost label (no / low / medium / high cost) and one line on what it does.
- **Cost labels** are judgments from the passes involved, not measurements: render distance high (memory, loading and frame time), far view, smooth lighting and screen-space ambient occlusion medium, ambient occlusion, loading time and field of view low, brightness and fog free.
- **Brightness** (0–100 %) lifts dark light levels in the terrain shader: `mix(l, 15·(1 − (1 − l/15)³), 0.6·b)`, in `camera.fog.w`. 0 leaves the light curve unchanged, so the golden images do not change.
- **Search:** the field above the tabs filters every setting by its name and note in the menu language; matching graphics options are drawn in place, and settings on other tabs show as buttons that open the tab.
- **Not in the engine yet**, so no switch: clouds, weather, dynamic (held-item) light, resolution scale, an upload budget for GPU meshes. Shadows and anti-aliasing come from shader packs (`[shadow]`, TAA jitter); the Weak PC preset turns the pack off.
- **Preview:** `menu_preview` draws `settings-graphics`, `settings-advanced`, `settings-gpu`, `settings-search` and `hud-large` (HUD scale 1.5).


## Developer launcher (T1-64, ADR-0022 Proposed)

Until signed releases exist, the game is played from the git repository. `crates/launcher` is a separate small window for that: it is a development tool, not the player launcher of ADR-0010.

**Install once** (needs [git](https://git-scm.com/downloads) and [Rust](https://rustup.rs)):

```bash
git clone https://github.com/arburano/Minecraft-rust.git
cd Minecraft-rust
cargo install --path crates/launcher     # puts `launcher` on the PATH (~/.cargo/bin)
launcher
```

The launcher remembers the clone it was built from and the branch checked out there. Both can be changed in the window, and are saved in `<data>/launcher/launcher.toml`.

| Button | What it does |
| --- | --- |
| **Check for updates** | `git fetch origin <branch>`, then lists the commits on origin that the clone lacks. Runs at start. |
| **Download and build** (**Build** when there are no new commits but the commit is not built yet) | A fast-forward `git merge` (refused, with the reason, when the clone has local edits or local commits), then `cargo build --release -p client` with the log shown live, then installs the result. |
| **Play** | Starts the installed version. Its output goes to `<data>/launcher/logs/game-<time>.log`; when it exits with an error, a crash report is filed (below). |
| **Run tests** (T1-65) | `cargo test --workspace --no-fail-fast`, output shown live; then a test report is filed. |
| **Push reports and logs** (T1-65) | Pushes every report not pushed yet, with the launcher's logs. |

The window also has the **machine name** used in reports (default `laptop`) and **Push reports automatically** (on by default).

**Installed versions.** After a build, `target/release/client`, `mods/` and `builds/` are copied to `<data>/launcher/versions/<commit>/`, and `<data>/launcher/current.txt` names it. The game runs from there, never from `target/`, so a rebuild while it runs does not hit a locked file, and a failed build keeps the last good version. Two versions are kept. `<data>` is the game's data folder (`voxel-engine` under `%APPDATA%`, `~/Library/Application Support` or `~/.local/share`).

**Command line:** `launcher [--repo <dir>] [--branch <name>] [--check | --update | --play | --test | --push]`.
- `--check` exits with 10 when an update or a build is due, 0 when not.
- `--test` runs the tests and files a report; it exits with 1 when a test failed.
- `--push` pushes the saved reports and logs.
- On Windows, release builds of the launcher have no console, so use the window there.

**Updating the launcher itself.** It cannot replace itself while it runs. When new commits touch `crates/launcher`, the log says so; run `cargo install --path crates/launcher` again with the launcher closed.

**Tests:** `crates/launcher/tests/git.rs` runs the steps against temporary repositories:
- new commits are seen, newest first;
- a fast-forward works;
- local edits and local commits are refused without changing anything;
- a missing repository gives a clear error;
- an install is self-contained and two versions are kept;
- the settings round-trip.

`cargo build` itself is exercised by hand (task report).

### Action log and reports (T1-65)

**Action log.** Every button, command-line action, result and error is a line in `<data>/launcher/logs/launcher-YYYY-MM-DD.log` (`2026-12-11 19:43:05Z action Checking for updates`). The game's output of each run is in `logs/game-<time>.log`, the output of each build in `logs/build-<time>.log`. The newest ten of each are kept.

**Reports** go to the branch `test-reports` of the same GitHub repository, so cloud sessions can read what happened on the owner's machines:

```text
README.md
reports/<machine>/INDEX.md                      one line per report, newest last
reports/<machine>/<time>-<kind>/report.md       kind: tests, build-failed, crash, logs (bench: T1-66)
reports/<machine>/<time>-<kind>/*.log           the whole output (cut to its last 4 MiB)
reports/<machine>/logs/launcher-*.log           copies of the action logs
```

A report has the machine (OS, CPU, cores, memory, GPU from wgpu, Rust), the commit and branch, and the result: for tests, the counts per binary and every failing test with its output; for a failed build or a crash, the last 300 lines.

- **Where they are committed.** In a second clone at `<data>/launcher/reports` (`--single-branch test-reports`), never in the game clone: the game clone stays clean, so updates stay fast-forward. The branch is created as an orphan on the first report.
- **Pushing.** Fetch, rebase onto `origin/test-reports` (never a conflict: each machine writes its own folder), push. A push that fails (offline, no rights) keeps the commit; it goes with the next push. Pushing uses the owner's own git credentials, like `git push`.
- **Privacy.** Before writing, every text is scrubbed: the repository path becomes `<repo>`, the launcher folder `<launcher>`, the data folder `<data>`, the home folder `~`, the user name and git `user.name` become `<user>` (whole words only), the host name `<host>`, git `user.email` `<email>`. The commit is made with the owner's git identity, as for any other push to the repository; without one, `launcher@localhost.invalid`.

**Tests:** `crates/launcher/tests/reports.rs`: the branch is started and pushed to a bare origin and the game clone is untouched; a rejected push is kept and goes with the next; two machines push side by side; no path, name or email reaches the pushed files. Unit tests cover the UTC dates, the log lines, the `cargo test` parser and the scrubber.

## Launcher script and icon (T1-67)

Beside the launcher window above, for a developer who wants the game on the desktop without waiting for a
release build, the repository ships a launcher script and its own icon:

- `launcher/launch.cmd` (Windows), `launcher/launch.sh` (Linux, macOS): start
  the client in offline mode from a release build of the repository
  (`cargo build --release -p client`). Extra arguments go to the client; a
  `--offline-name` of the caller replaces the default one (`Player`), because
  the client takes that option once.
- `launcher/voxel-engine-launcher.ico`: the icon of the launcher (16–256 px).

It is not the launcher of ADR-0010: that one is the in-game menu and the
updater, which ship with a release. These scripts only start a client built
from a source checkout, in offline mode (development and private tests only,
`docs/legal.md` rule 7).

A desktop shortcut on Windows is one command. The shortcut must have no
arguments of its own: the script already passes the offline name, and the
client refuses the option twice.

```powershell
$root = "<repository>"
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut("$([Environment]::GetFolderPath('Desktop'))\Voxel Engine.lnk")
$lnk.TargetPath = "$root\launcher\launch.cmd"
$lnk.Arguments = ""
$lnk.WorkingDirectory = $root
$lnk.IconLocation = "$root\launcher\voxel-engine-launcher.ico,0"
$lnk.Save()
```
