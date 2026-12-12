# T1-67. Development launcher with its own icon

- **Status:** done (2026-12-07, laptop; owner: the game on the desktop)
- **Depends on:** —
- **Owner:** agent (laptop)

The number was T1-64 at first; the branch `autopilot` took T1-64 for the
launcher window (ADR-0022), so this task was renumbered to T1-65, and then to T1-67 when
`autopilot` took T1-65 for the launcher's tests and reports.

## Goal

Owner request (2026-12-07): the game should be on the desktop with a launcher
of its own — the first attempt put the icon of the game (a grass block) on the
shortcut, which is not what a launcher looks like. The launcher needs its own
icon, and the launcher itself belongs to the repository, not only to one
machine.

The launcher is **not** the launcher of ADR-0010: that one is the in-game menu
and the updater, which ship with a release. This is a development launcher: it
starts a client built from a source checkout, in offline mode.

## Deliverables

- `launcher/launch.cmd` (Windows), `launcher/launch.sh` (Linux, macOS): start
  the client in offline mode from a release build of the repository; extra
  arguments go to the client; a missing build is reported instead of a silent
  failure.
- `launcher/voxel-engine-launcher.ico`: the icon of the launcher (16, 24, 32,
  48, 64, 128 and 256 px in one file, classic DIB entries).
- `docs/architecture/client-menu-and-updater.md`: the section "Launcher
  script and icon (T1-67)", with the command that creates the desktop shortcut.
- Task report `task-reports/t1-67-launcher-script-and-icon.md`.

## Out of scope / follow-up

- The icon of the client executable itself (`client.exe` still carries the
  default icon of Windows): embedding a resource into the binary is a separate
  change and needs a build-time step.
- The updater of ADR-0010, the release channel and the signed manifest: not
  part of a development launcher.
- A shortcut for a published build (a folder with the updater, the versions and
  the cache) comes with the updater.
