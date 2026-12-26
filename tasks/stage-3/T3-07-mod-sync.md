# T3-07. Mod sync: the client installs a server's mods

- **Status:** needs-owner (cloud part done; owner check left, see below)
- **Depends on:** T3-02, T2-08
- **Owner:** agent (cloud) + owner check

## Goal

Joining a server downloads the mods the client lacks (stage 3 exit: one test data mod and one WASM mod install automatically).

## Deliverables

- The server's mod manifest (mods, versions, side, SHA-256, signatures) and `mod_manifest_hash` in `Welcome`; files sent over the control channel or a dedicated stream, with size limits.
- A content-addressed cache; SHA-256 and signature checked before anything is loaded; the player confirms before code from a new publisher runs.
- Menu screens: progress, errors, cancel.

## Acceptance criteria

- [x] An integration test: an empty client joins, installs one data mod and one WASM mod, and plays.
- [x] A wrong hash, a wrong signature, an oversized or path-escaping archive are refused (tests).

## Result (2026-12-26)

Implemented as described in [mod-sync.md](../../docs/modding/mod-sync.md); report: [task-reports/t3-07-mod-sync.md](../../task-reports/t3-07-mod-sync.md). Tests: `crates/client/tests/mod_sync.rs`, `crates/modsync`. "Plays" means joining, registering the mods' blocks and moving: the server does not run mod code yet (T3-03) and client components are not run (T3-06).

## Owner check

On the laptop, sign two test mods (`engine-cli keygen`, `engine-cli sign`), run a server with them and join with a client that does not have them: the mod sync screen shows the publisher and size, "Trust and install" joins, "Cancel" returns to the multiplayer screen, and a second join asks nothing. The screen has not been seen running (no display in the cloud).

## Out of scope

Downloading from a registry (T3-09). Key trust follows open question 28.
