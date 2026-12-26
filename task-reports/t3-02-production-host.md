# T3-02: Production mod host

Task: [tasks/stage-3/T3-02-production-host.md](../tasks/stage-3/T3-02-production-host.md). Date: 2026-12-26.

## What was done

- **Manifest** (`crates/world/src/manifest.rs`, `modset.rs`): `[mod] api` and `side`, `[wasm]`, `[permissions]`, `[budget]` and `[[component]]` are parsed and validated while the mod set is resolved. `ModInfo::code` holds the result. Unknown tables and unknown keys in the new tables are now errors.
- **Permissions** (`modhost`): every import of a component is checked before linking against the mod's permissions, its required capabilities and the build's; the error names what would grant each refused import.
- **Loading** (`ModHost::load_mods`, `ModSpec`): the server or client mods of a build, in load order, all or nothing. A component without `engine:api/guest` now fails at load, not at instantiation.
- **Instances** (`WorkerMods`): one instance per mod per worker thread from the pooling allocator, serving every region; a trapped one is replaced. Component state is keyed per mod, and registrations moved from the region into the instance.
- **Budgets:** soft limit reported once per region tick; hard limit `min(4 × tick_ms, 50 ms)` over all hooks of the mod in that tick, enforced by epoch; `memory_mb` by a store limiter; a mod is disabled for all workers after 3 failures within 1,200 ticks.
- **Compile cache:** `HostConfig::cache_dir` uses Wasmtime's on-disk cache (keyed by the SHA-256 of the component and compiler settings, in a folder per Wasmtime version). It needs no `unsafe`, unlike `Component::deserialize`.
- **Tests:** manifest rules (3 tests), import policy (2), declared components (1), and 9 integration tests in `crates/modhost/tests/production.rs` with the real hello component (disabled mods beside a healthy one, memory, failure window, several workers, state, soft budget, link errors with text components, server limits, cache). The hello mod got a system that allocates 40 MiB. `modhost` and `world` tests pass; clippy with `-D warnings` passes for the whole workspace; the `server` tests with `mod.toml` fixtures (`capabilities`, `zones`) pass.
- **Bench** `modhost_cold_start` (cloud VM, 4 vCPU Xeon 2.1 GHz, 3 runs, no other build running): warm cache 0.60–0.64 ms (3.46–3.83 ms with a new engine) against the 50 ms budget, 12.0–12.4 ms without a cache; a generated 983 KB component 3.6–3.7 ms warm, 177–179 ms uncached. [Table](../docs/process/performance-budgets.md#t3-02-measurements-2026-12-26). New dev-dependency `wat` (already in the lock file through wasmtime) generates that component.

## What went wrong

- A test expected an empty component to fail at load; it loaded, because the export was only looked up at instantiation. The host now checks it at load.
- A first test run used `--locked` for the guest build while the new dev-dependency was not yet in `Cargo.lock`, so the 10 existing component tests failed; updating the lock file fixed it.

## Issues encountered

- **Open question 30** (new): the disable threshold (3 failures within 1,200 ticks, until restart) and the server ceilings (50 ms hard time, 256 MiB) are my defaults. A small `tick_ms` gives a tight hard limit (0.2 ms gives 0.8 ms) that scheduling noise can exceed on a loaded machine.
- **No WASI or capability interface exists yet.** `filesystem` and `network` can be declared, but a component that imports them is refused with "this host does not provide the interface yet". The `engine:api/grids` rule is in place for the future interface (T4-04).
- **For T3-03:** the server does not load mods yet and sets no `cache_dir`; it has to choose a server-only folder (the cache holds native code), call `begin_region_tick` with the server tick, hold `hook_scope`, honour systems and subscriptions, and print the disable and over-budget messages (the library returns them, it does not log). Region component state is keyed by load-order index, so saving it must use the mod id. `HostConfig::workers` must be at least the number of threads that take `LoadedMods::worker()`, or a full instance pool would be counted as a mod failure.
- A mod that fails only in `init` is retried on each call until it is disabled.
- Not measured: the laptop, and a start with a cold OS page cache. Not run: the full workspace tests (another build was running them on this machine for most of the session).
