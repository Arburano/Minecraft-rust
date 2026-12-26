# T3-08: updater with signed updates and rollback (cloud part)

## What was done

- **`crates/updater`** (was a skeleton):
  - signed manifest (ed25519, detached signature over the exact bytes), validation of names, paths and sizes, per-channel serial against replay;
  - HTTPS (or loopback HTTP, or a directory) download; SHA-256 of every download and every installed file;
  - `zstd --patch-from` deltas, with the whole file as the fallback when there is no delta or it fails;
  - assembly in `versions/<version>.partial`, then rename, then an atomic `state.json`;
  - launch with `--launched-by-updater`, rollback of a version that exits with an error before its first menu frame, and no reinstall of it;
  - channels (`--channel` or `updater.toml`), self-update on the next start, a lock against two updaters.
- **`make-release`** (second binary of the crate): `keygen`, `public-key`, `publish` (manifest, signature, files, deltas). It uploads nothing.
- **`client`:** the `--launched-by-updater` flag; at the first menu frame the client creates the file named by `VOXEL_UPDATER_READY_FILE`.
- **Docs:** release format and publishing commands in `client-menu-and-updater.md`; owner steps in the task file.
- **Keys:** none in the repository. Tests use fixed throwaway seeds; the manual checks used a generated key in a temporary folder.

**Dependencies** (all in `[workspace.dependencies]`):

| Crate | Why | Note |
| --- | --- | --- |
| `ureq` `=3.4.0` | blocking HTTP, no async runtime | MIT/Apache-2.0; provider `ring`, system certificate store |
| `rustls` | choosing that provider | already in the lock file |
| `getrandom` | key generation | already in the lock file |
| `ed25519-dalek`, `sha2`, `zstd` | signature, hashes, deltas | already declared for the workspace; `ed25519-dalek` is new to the lock file (BSD-3-Clause) |

**Checks** (cloud VM, 4 vCPUs, Linux x86_64):

- `cargo test -p updater`: 14 integration tests pass. They include a network cut halfway through the downloads over a local HTTP server (old version stays, the retry finishes), a manifest with a wrong key, changed bytes, wrong channel, escaping paths and an older serial (all refused), damaged downloads, delta fallback, rollback, self-update.
- `cargo test -p client` passes; `cargo clippy` with `-D warnings` is clean for `updater` and `client`.
- By hand: the release updater installed the real client from a local release under Xvfb, the client reported its first frame and the version was confirmed. An HTTPS request from the updater completed (a 404 from a public host).
- The updater binary with a key built in, stripped: 3.7 MB (one build, release profile).

## What went wrong

- ureq's default TLS provider is `aws-lc-rs`, a second provider and a C/CMake build next to `ring`. Replaced by `ring`, chosen explicitly.
- ureq 3.6 raises `rustls` to 0.23.49, which deprecates the provider functions `crates/net` uses, so `-D warnings` failed for `net`. Pinned ureq to 3.4.0, which keeps the locked `rustls` 0.23.46.
- The first name-length limit (128) refused the delta file names (two hashes); now 200.
- The first install failed because `state.json` was written before the folder existed; caught by the tests.
- The first hand run of the real client failed in the container (`libxkbcommon-x11` missing). The updater reported it correctly; after installing the library the run passed.

## Issues encountered

- **Owner steps** (release hosting, the real key, the Windows check on the laptop): listed in the task file. The task is `needs-owner`.
- **Windows is not compiled or tested here.** CI runs on Linux only. The tests that start a game use shell scripts and run on Unix only.
- **Deviation from the spec's layout:** `state.json` on every platform instead of a `current` link or `current.txt`, so the version and the rollback data change in one rename.
- **Limits:**
  - a version that crashes after its first menu frame, or hangs before it, is not rolled back;
  - a new updater that does not run has no rollback, and on Windows there is a short moment between two renames with no `updater.exe`;
  - a version marked failed stays refused under that version name, even if the cause was the machine (a driver); the fix is a new version;
  - downloads are not resumed: after a drop, the next run downloads again;
  - a first install that fails to start has nothing to go back to;
  - `ureq` stays at 3.4.0 until `net` moves to the newer `rustls` API.
- No code signing, installer or key rotation; none is in the task.
