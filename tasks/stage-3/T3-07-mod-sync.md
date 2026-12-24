# T3-07. Mod sync: the client installs a server's mods

- **Status:** todo
- **Depends on:** T3-02, T2-08
- **Owner:** agent (cloud) + owner check

## Goal

Joining a server downloads the mods the client lacks (stage 3 exit: one test data mod and one WASM mod install automatically).

## Deliverables

- The server's mod manifest (mods, versions, side, SHA-256, signatures) and `mod_manifest_hash` in `Welcome`; files sent over the control channel or a dedicated stream, with size limits.
- A content-addressed cache; SHA-256 and signature checked before anything is loaded; the player confirms before code from a new publisher runs.
- Menu screens: progress, errors, cancel.

## Acceptance criteria

- [ ] An integration test: an empty client joins, installs one data mod and one WASM mod, and plays.
- [ ] A wrong hash, a wrong signature, an oversized or path-escaping archive are refused (tests).

## Out of scope

Downloading from a registry (T3-09). Key trust follows open question 28.
