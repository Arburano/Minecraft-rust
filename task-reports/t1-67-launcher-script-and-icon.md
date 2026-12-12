# T1-67 report: development launcher with its own icon

The number was T1-64 at first; the branch `autopilot` took T1-64 for the
launcher window (ADR-0022), so this task was renumbered to T1-65, and then to T1-67 when
`autopilot` took T1-65 for the launcher's tests and reports.

## What was done

**What was asked.** The game should be on the desktop, started by a launcher
that has its own icon. The first attempt put the icon of the game (a grass
block) on the desktop shortcut, and the owner asked for the icon of the
launcher instead.

**What was done.**

- **The launcher** (`launcher/launch.cmd`, `launcher/launch.sh`): starts the
  client in offline mode from a release build of the repository
  (`cargo build --release -p client`). Extra arguments go to the client. When
  the build is missing, the launcher says so and how to build it instead of
  failing silently. Offline mode is development and private tests only
  (`docs/legal.md` rule 7), like the `--offline-name` flag itself. A
  `--offline-name` of the caller replaces the default one, because the client
  takes that option only once.
- **The icon** (`launcher/voxel-engine-launcher.ico`): a rocket lifting off a
  grass block, drawn in the pixel-art style of the game. Seven sizes in one
  file (16, 24, 32, 48, 64, 128, 256 px).
- **The documentation** (`docs/architecture/client-menu-and-updater.md`,
  section "Launcher script and icon (T1-67)"): what the launcher is, that it is not
  the launcher of ADR-0010, and the command that creates the desktop shortcut.
- **Task and report:** `tasks/stage-1/T1-67-launcher-script-and-icon.md`, this report, a row in
  `tasks/README.md`.

**The icon format.** The first build of the `.ico` stored the sizes as PNG
images inside the file. Windows Explorer reads such a file, but the icon API
of Windows (`System.Drawing.Icon`) does not: it returned noise instead of the
image. The file was rebuilt in the classic format — a 40-byte
`BITMAPINFOHEADER`, the pixels bottom-up and the AND mask per size — which
every reader understands. The sizes are produced by `System.Drawing`
(nearest neighbour, so the pixel art stays sharp) and assembled into the file
by a short script.

**Verified** on the owner's machine (Windows):

- The launcher icon is read back by the icon API of Windows
  (`System.Drawing.Icon`, 48 px) and shows the rocket; the shortcut carries
  that file as its icon.
- The desktop shortcut starts the game: the process comes up with the window
  "Voxel Engine (working title)". The script also works when it is started
  from another directory (it changes to the repository itself), with the
  default name and with a name of the caller.
- `launcher/launch.sh` was not run on Windows; it is the same three steps as
  the Windows script (change the directory, check the build, start the
  client).

**Numbers.** None: the launcher is a script and an icon, no measurement is
involved.

## What went wrong

- **The wrong icon the first time.** The desktop shortcut was made to point
  straight at `client.exe` and carried the icon of the game. The owner wanted
  the launcher to have an icon of its own, so the shortcut now points at
  `launch.cmd` and carries the launcher icon. The icon of the game was not
  committed; it is only the icon of the launcher that the repository ships.
- **The `.ico` was unreadable by the icon API.** The PNG-in-`.ico` format was
  accepted by Explorer but produced noise through `System.Drawing.Icon`; the
  file was rebuilt in the classic DIB format.
- **A first attempt at the icon assembly had the wrong entry layout.** The
  offsets of the 16-byte directory entries were written relative to the whole
  header instead of relative to the entry, so the file was rejected with
  `ERR_OUT_OF_RANGE`. Fixed by writing each entry into its own buffer.
- **The launcher did not start the game on the owner's machine.** The desktop
  shortcut carried the argument `--offline-name Player` and the script passed
  the same option, so the client refused to start with "the argument
  '--offline-name <NAME>' cannot be used multiple times" and the window never
  appeared. The script now adds the default name only when the caller does
  not pass one, the shortcut has no arguments of its own, and the stale
  `Minecraft-Rust.lnk` from an older checkout was repointed to the new
  launcher.

## Issues encountered

- **The icon of the client executable itself is still the default one of
  Windows.** Embedding an icon into the binary needs a build-time step
  (a resource compiler or a post-processing tool) and is not part of this
  task; the task file lists it as a follow-up.
- **The launcher is a development tool, not a product.** ADR-0010 keeps the
  in-game menu and the updater as the launcher of a release; the scripts here
  only start a client built from a source checkout. The distinction is stated
  in the task file and in the documentation.
- **The desktop shortcut is not in the repository.** Its paths are the paths of
  one machine, so the repository ships the script, the icon and the command
  that creates the shortcut instead.
