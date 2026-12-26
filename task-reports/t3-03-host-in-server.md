# T3-03: Mods in the server tick

Task: [tasks/stage-3/T3-03-host-in-server.md](../tasks/stage-3/T3-03-host-in-server.md). Date: 2026-12-26.

## What was done

- **`modhost`:** component values moved from the fixture region into `ModData`, keyed by mod id and component name, with an anchor column and the tick of the last write. A `Region` can now hold a server region's `WorldMap`, lent for the hooks by swapping. `LoadedMods::reload` recompiles one mod and `WorkerMods::replace` installs it; declarations are kept when a trapped instance is dropped.
- **`server`:** `mods.rs` (`ModRuntime`: one set of instances per region thread in a bounded channel, reload off the tick, operator messages, the data files, the default cache folder) and `region_mods.rs` (events, messages and systems by phase inside the region tick, under `hook_scope`, per-region timings). The world delivers events and `send-to` next tick by column, places component values again after merges and splits, saves and restores them (players' with the player), and keeps the values of mods that are not loaded. Server binary: `--mod-cache-dir`, console commands `profile mods` and `mods reload [id]`. Behaviour is described in [wasm-api.md](../docs/modding/wasm-api.md#in-the-server).
- **Dependencies:** `server` now depends on `modhost` and `bitcode` (both already in the workspace). The client gets wasmtime through its embedded server.
- **Test mod:** `hello-mod` features `probe` and `probe-loop`. A second guest crate would have needed a second `unsafe` allocator, which ADR-0012 allows only in that crate.
- **Tests:** 5 headless tests in `crates/server/tests/mods.rs` (blocks and counters over save and load, with a run without the mod in between; looping mod disabled while ticks and the player go on; `send-to` across a merge and a split; reload to new code and back; a started server with cache and profile), a reload test in `modhost`, unit tests of `ModData` and of the data file. `cargo test -p server -p modhost`: 108 passed, 1 ignored. `cargo clippy --workspace --all-targets` with `-D warnings` passes.
- **Numbers** ([table](../docs/process/performance-budgets.md#t3-03-measurements-2026-12-26); cloud VM, 4 vCPU, 3 runs per side, not idle): 8 regions, 64 players, mean tick 0.32–0.34 ms without mods and 0.41–0.45 ms with the test mod; p99 0.61–0.63 ms and 0.77–0.81 ms. Allocations of a warm tick without mods are the same as on the base commit.

## What went wrong

- The first version added 7 allocations to every 30 s autosave without mods (the empty mod-data save). Found by comparing allocation counts with the base commit; fixed.
- Splitting the client messages out of `apply_edits` first dropped inventory-only updates (no block change, no ack). Found in review before the first commit; no test covers that case specifically.
- Instance worlds first skipped saving players' values at stop together with the dimension file. Fixed before the first commit.
- The disk ran low during the work (shared with other agents): incremental caches of this worktree were deleted and later builds ran with `CARGO_INCREMENTAL=0`.

## Issues encountered

- **Open questions 31 and 32** (new): the meaning of a component value on an id that is not a live entity (the WIT has no position for it), and who may run the mod commands. Question 31 should be settled before T3-04 freezes API 0.2. Numbers may collide with those added by work done in parallel (T3-07).
- **Limits of this version:** `entity-damaged` is never sent (no damage in the engine); `host-log` messages are still discarded (as before); mods' writes ignore zones; walkers' values are not saved, like walkers; component values are not replicated to clients (T3-06); `send-to` cannot cross dimensions; a message to a column nobody holds is dropped.
- **Cost that grows with data:** every value is cloned at autosave (on the world thread) and placed again whenever a player crosses a column border. Fine for the small sets tested; large ones need measuring.
- A trapped instance is replaced inside the tick, and `init` may take up to `init_limit` (500 ms) there, at most until the mod is disabled.
- Reload is by command; there is no file watching (T3-05 `engine-cli dev` can send the command).
- Not measured: the laptop, many mods, a tick-time comparison of the server without mods against the base commit (only allocations were compared). Not run: the full workspace tests; `wasm-tools` (the WIT did not change).
