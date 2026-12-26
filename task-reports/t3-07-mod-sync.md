# T3-07: Mod sync

Task: [tasks/stage-3/T3-07-mod-sync.md](../tasks/stage-3/T3-07-mod-sync.md). Date: 2026-12-26. Specification: [docs/modding/mod-sync.md](../docs/modding/mod-sync.md).

## What was done

- **New crate `modsync`:** canonical mod package (limits, path rules), publisher signatures (`mod.sig`, ed25519), the server's repository and `mod_manifest_hash`, the client's content-addressed cache and publisher trust. Dependencies are workspace ones already in the lock file (`ed25519-dalek`, `sha2`, `zstd`).
- **Protocol version 15:** `FetchMods`, `GetMod`, `ModManifest`; `Welcome.mod_manifest_hash` is real. Only the header golden file changed.
- **Server:** packs the build's mods at start and serves them on a separate connection (at most 8, 10 minutes each, each package once). The game connection and the tick code are unchanged.
- **Client:** check, confirm new publishers, download with progress and cancel, verify, cache, build the server's mod set, join; a "Server mods" menu screen in English and Ukrainian.
- **`engine-cli keygen` and `sign`.** `world::modset`: `ModSet::from_mods`, `mods_root`, `installed` is public.
- **Tests:** `modsync` 10 (hash, signature, publisher change, oversized, path escaping, non-canonical and extra files, cache tampering), `protocol` manifest limits, `engine-cli` 1, `crates/client/tests/mod_sync.rs` 3 (an empty client installs a data mod and a mod with a WASM component and plays; installed mods and a changed hash; a server that lies about packages, and cancel). No benchmarks: the task has no numbers, and nothing was measured.
- **Checks (cloud VM):** `cargo fmt`; `clippy --workspace --all-targets` with `-D warnings`; tests of `modsync`, `protocol`, `world`, `server`, `engine-cli` and `client`.

## What went wrong

- The disk filled during a test build (shared with another agent's build). I removed this worktree's incremental data and built with `CARGO_INCREMENTAL=0`.
- A client that refused a server (changed hash) or finished a sync dropped its runtime before the close reached the server, which would have held the player name or a sync slot until the idle timeout. Both now close and wait, at most 1 s.
- In the full `client` test run, `mod_sync::installed_mods_are_used_unsigned_and_changes_are_noticed` failed because the server had not yet seen the refusing client leave; the test now retries the join.
- In the same run `instances::an_instance_is_played_and_removed_without_leaks` failed with "never played inside" (load average about 8); it passed when run again alone with `mod_sync`. I did not run it on the base branch. The two other client test targets and all other tests passed in that run; after the fix only `mod_sync` and `instances` were run again.

## Issues encountered

- **Owner check left:** the mod sync screen has not been seen running (no display). Steps are in the task file.
- **Client components are verified but not run** (T3-06), and the server does not run mods yet (T3-03), so "plays" covers blocks, data and movement.
- **Open question 28** ("for now"): trust on first use after asking, a changed key for a known mod id is refused. A publisher that loses its key needs players to edit `modcache/trust.toml`; there is no screen for it. A mod id is pinned across all servers, so two publishers cannot both ship a mod with one id to one player.
- **Open question 41** (new): unsigned mods are never installed. So a server whose base mods differ from the client's (another game version, or a Windows checkout that changed line endings) needs those mods signed, or the client is refused.
- **Server admission only:** the sync connection uses the same offline-mode admission as a join and the server certificate is not verified in offline mode (`net::client_endpoint_offline`). Package signatures protect the content; the manifest's build id and the choice of which mods are listed are only as trustworthy as the server.
- Every server, including the single-player embedded one, now reads and compresses its mods at start; the added start time was not measured.
- A mod with a file name outside the portable set (spaces, non-ASCII) or over the limits now stops the server from starting.
- The cache is never cleaned. A build's presentation (title, colors) is not synced. `bots` and tests that use `Remote` directly do not sync.

## Fix after the merge with T3-03

- The server now loads a mod's server component (T3-03), so the empty `(component)` the join test used as `server.wasm` was refused. The test now builds the `hello` probe mod for the server half. Found by the full workspace run on the merged branch.
