# T4-09: Instances

## What was done

- `world::dimension`: the `[instance]` table (template folder, limit, idle time, spawn) with its checks.
- `server::instances` and `server::node`: instance worlds created and dropped at run time, parties, limits, enter and leave with the way back, idle removal, `Server::instances()`, the `/instance` command of offline servers. The `instances` capability now has its subsystem entry.
- `ServerConfig::max_instances` (16).
- Documents: `docs/architecture/instances.md`; a link from `dimensions.md`.
- Tests: `crates/client/tests/instances.rs` (a real client: party and limits, the stored floor arrives, removal returns the player, idle expiry, quitting inside, no folders or threads left after many cycles), definition checks in `world`, the capability test now uses `progression` as the unimplemented one.
- Memory, cloud VM, release, 4 runs: see `instances.md`, "Cost".

## What went wrong

- The first version of the leak check compared too short batches: threads varied by a few between them and it failed once. It now compares 10 with 20 runs after a warm-up.

## Issues encountered

- Memory grows by 11–16 MiB between 10 and 20 played runs and levels off later; it is glibc arena behaviour, not instance data (flat with `MALLOC_ARENA_MAX=1`).
- No far view, moving grids or zones inside instances yet.
- Not tried in the game with a window; no shipped build defines a template.
