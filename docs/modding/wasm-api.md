# WASM API

Contract: [`../../wit/engine-api.wit`](../../wit/engine-api.wit), package `engine:api@0.2.0`. The previous major, 0.1.1, is frozen in [`../../wit/v0.1`](../../wit/v0.1/engine-api.wit) and still loads. Syntax check (in CI): `wasm-tools component wit wit/engine-api.wit`. Rust mods use the [SDK](writing-mods.md).

## Running the stage-0 spike

```bash
rustup target add wasm32-wasip2
CARGO_PROFILE_RELEASE_PANIC=abort cargo build -p hello-mod --target wasm32-wasip2 --release
cargo run -p modhost --example hello -- target/wasm32-wasip2/release/hello_mod.wasm
cargo test -p modhost -- --nocapture
cargo bench -p modhost --bench hooks
```

Tests and benchmarks build the actual Rust guest automatically into a separate `target/guest` directory (or `$CARGO_TARGET_DIR/guest`). A missing target is an error, not a skipped test. The guest uses the SDK's generated bindings and a `no_std` allocator boundary approved in [ADR-0012](../adr/0012-no-std-guest-allocator.md); its imports are exclusively `engine:api`, with no WASI clock, filesystem, network, or environment.

`ModHost` owns a shared epoch-enabled engine and watchdog; `PreparedMod` caches pre-linking and creates pooled worker instances. A `modhost::Region` is either a single-section fixture with caller-provided state IDs (the reference used by tests and benches) or a server region's live columns. What a server loads mods with is described in [Loading mods](#loading-mods), and how it runs them in [In the server](#in-the-server).

Each hook stages block writes, component registrations/values, and outgoing messages. Reads see staged writes; only successful, within-budget calls commit. A rejected write poisons the transaction even if the guest ignores its error. Traps and deadlines discard all pending changes. A trapping component instance is not reused; the caller can continue other systems and instantiate a replacement with the retained host state. A failed transaction without a Wasm trap does not poison the instance.

The epoch watchdog requests checks every 200 microseconds, but only while at least one hook call is in flight (an atomic in-flight counter parks the watchdog thread while the server is idle). Store callbacks compare the actual per-hook deadline, so an early epoch cannot interrupt an unexpired hook. The watchdog thread and the calling worker thread run at raised priority for the duration of a call (or of a whole run of calls, see [Hook scope](#hook-scope)): the epoch check executes on the worker thread, so an off-CPU worker cannot observe the increment, and priority elevation of the watchdog alone does not bound the overrun under load. Interruption backtraces are disabled (`wasm_backtrace_max_frames(None)`). This is not an OS real-time guarantee: per owner decision No. 11 the CI functional test asserts a ≤ 10 ms deadline-to-return overrun, while ≤ 1 ms p99 on a quiet desktop is a measured latency target, reported in [performance budgets](../process/performance-budgets.md), not a CI assertion. The on-demand measurement (`cargo test -p modhost --release --test interruption_latency -- --ignored --nocapture`, ≥ 1,000 interruptions, run quiet and under load) reports p50/p90/p99/max and the breakdown via `ModWorker::last_interruption()` (`InterruptionTiming`: deadline → epoch-callback interrupt → host return; the observer-side gap after the return is reported separately). Wasm epochs cannot preempt Rust host imports; those are bounded and check deadlines, and the hook is checked again before commit.

The host caps each guest memory at the mod's `memory_mb` (32 MiB by default), staged block/component writes at 16,384 per hook, component registrations at 64, and staged component/message payloads at 1 MiB. The write and payload limits are spike limits, not a complete production resource-accounting policy. Canonical ABI lifting/lowering of owned strings/lists allocates (per message in `on-events`; `on-messages` avoids it), as does the simple host component map; transaction vectors retain their capacity. The benchmark includes these costs instead of treating the old `list<u32>` experiment as a measurement of typed string events.

## Loading mods

`ModSpec::server_mods(&mod_set)` lists the mods of a build with server code, and `ModHost::load_mods` compiles and links all of them (T3-02). One mod that cannot load fails the set.

- **Imports.** Before linking, every import is checked against what the mod was granted. The core interfaces of `engine:api` (`types`, `world-access`, `components`, `block-components`, `host-log`) are open to all; `commands` needs `[permissions] commands = true`; a capability interface (`grids` needs `moving_grids`, `zones` needs `zones`) needs the capability in `[requires]` and in the build (ADR-0018 rule 5); `wasi:filesystem` and `wasi:sockets`/`wasi:http` need their permission; anything else is refused. The error lists every refused import with what would grant it. No WASI interface is implemented yet, so a granted one is still refused, with a different message.
- **Instances.** Each worker thread takes `LoadedMods::worker()`: one instance per mod per worker, from the pooling allocator, serving every region that worker ticks (the region is passed to each call). Component state is in the region, keyed by the mod id and the component name. A trapped instance is replaced on the next call and `init` runs again.
- **Budgets.** `begin_region_tick` starts the count. The soft limit (`tick_ms`) is reported once per region tick and counted. The hard limit, `min(4 × tick_ms, HostConfig::tick_limit)`, covers all hooks of the mod in that region tick: each call gets what is left, as an epoch deadline. Instantiation and `init` have their own limit (`init_limit`, 500 ms).
- **Failures.** A trap, an overrun, a rejected write, a refused memory growth followed by a failure, or a failed instantiation counts. Three within 1,200 ticks disable the mod for all workers, and the failing call returns the message to show (open question 30). Other mods keep running.
- **Compile cache.** `HostConfig::cache_dir` turns on Wasmtime's on-disk cache, keyed by a hash of the component, the compiler settings and the Wasmtime version. Its files are native code that the host runs, so only the server may write there; it must not be inside a mod's data folder. Wasmtime cleans the folder up by itself. The server binary uses the user's cache folder (`voxel-engine/server-mods` under `XDG_CACHE_HOME`, `~/.cache` or `LOCALAPPDATA`; `--mod-cache-dir` overrides), never the world folder: a world taken from someone else must not bring native code.

## In the server

T3-03, `crates/server` (`mods.rs`, `region_mods.rs`). A server whose build has no mod with server code creates nothing of this, and its tick allocates what it did before.

- **Where hooks run.** Inside each region's tick, for every region with a live column, on that region's columns only (ADR-0008). A position outside them (column not live in this region, or outside the world height) is `out-of-region`. Instances: one set per region thread, lent to a region for its tick.
- **Order in a region tick.** Spawning; the events and messages of the previous tick; `pre-tick` systems; player movement, grids, walkers; `simulate` systems; players' edits; `post-tick` systems; block changes and acks to clients; column streaming and replication. Within a phase, mods run in load order, systems in the declared order, every `every-n-ticks` of the world's tick (0 counts as 1).
- **Writes** of a hook apply together when it returns in time, to the live columns, and reach clients and the saved world like a player's edit. Zones (`zones` capability) do not restrict mods.
- **Events** are collected during a tick and delivered in one batch at the start of the next one, to the region that then owns the column they happened at: `block-broken`, `block-placed`, `player-joined`, `player-left` (also on travel between dimensions). `entity-damaged` is never sent: the engine has no damage yet. An event whose column no region holds goes to the spawn's region.
- **`send-to`** is delivered next tick, after regions merged or split, to the region that then owns the target column, as a `message` to every mod subscribed to `message` (name channels `<mod id>:<name>`). A message to a column no region of the dimension holds is dropped.
- **Component values** are kept by the host, per mod id and component name. A value on a live entity (player or walker) moves with it between regions. Any other id (use 0, or ids from 2⁶³ up: small ids are the engine's entity ids) belongs to the column where it was first written (the spawn column if the region holds it): it moves with that column, and each region has its own value of, say, id 0. When two meet in a merge, the newer write wins (open question 31). Values are saved every 30 s and at stop: a player's in `players/<id>.mods`, the rest in `moddata/<dimension>.bin`. Values of a mod that is not in the build are kept as they are. Walkers are not saved, so neither are their values; instances keep none.
- **Reload.** `mods reload [id]` on the server console (or `/mods reload [id]` in chat on an offline server) compiles the component files again off the tick and swaps them in between ticks. State stays; a disabled mod starts enabled. A mod that no longer compiles keeps its old code.
- **Profile.** `profile mods` on the console (or `/profile mods` in chat on an offline server, open question 32): per mod and dimension the failures and over-budget ticks, per region the calls and the mean and maximum time per tick since the region was created.
- **Messages to the operator.** Every failed hook, the message that disables a mod, and at most once per 10 s per mod that it went over its soft budget, on standard error.

## Interfaces added in 0.2

All writes and requests below are part of the hook's transaction: they apply together when the hook returns in time.

- **`block-components`:** component values attached to block positions, in a key space apart from the entity values. A value belongs to its block's column: it moves with the column between regions and is saved with the world. A position outside the region rejects the hook; `query` returns every value of the component in the region. Breaking a block does not remove its value: the mod does that on `block-broken`.
- **`commands`** (permission): `register` in `init`, then the export `guest-commands.on-command` runs in the region of the player who typed `/name args`, at the next tick. Names are `[a-z0-9_]`, up to 32 characters. The server's own names (`dimension`, `grids`, `instance`, `mods`, `profile`) are never a mod's; when two mods declare a name, the first in load order gets it. Every player may run a mod's commands (open question 51). `reply` sends a chat line to one player of this world.
- **`zones`** (capability `zones`): `at` gives the rules in force at blocks; `define` and `remove` change world zones of the mod's own namespace (`<mod id>:<name>`), saved in the world like operator changes ([zones.md](zones.md)). They take effect after the tick. Zones still do not restrict mods' own writes.
- **`grids`** (capability `moving_grids`): `list-grids`, `state` and `get-blocks` read the grids simulated in this region; `apply-forces` (point and force in the grid frame) and `apply-torques` (world axes) act on the next physics step (a force from a `simulate` or `post-tick` system one tick later than from `pre-tick`); `set-blocks`, `assemble` and `disassemble` are done between ticks. The export `guest-grids.on-grid-events` receives the outcomes (`assembled`, `assembly-failed`, `disassembled`, `refused`, `split`) and `impact` (a fragile block broke in a collision; other collisions are not reported), `sleep` and `wake` at a following tick. A refused `set-blocks` stops at the first refused block; the blocks before it stay changed.

## Previous major

A component built against 0.1 (`engine:api/guest@0.1.x`) is linked against the frozen contract in `wit/v0.1`. Its interfaces are a subset of 0.2 with identical types, so the host forwards them to the same implementation (`crates/modhost/src/previous.rs`); no adapter component is involved. `[mod] api = "^0.1"` stays valid. When 0.3 comes, 0.1 is dropped. For 0.x versions the minor number is the major.

## Hook scope

Raising and restoring the worker's priority costs system calls on every hook. A caller that runs several hooks in a row (a tick) holds `ModHost::hook_scope()` around them: the priority is raised once when the guard is created and restored when it is dropped, and the calls inside do not touch it. Calls outside a scope behave as before, so the overrun guarantee of T0-13 does not depend on the caller using it. The thread keeps the raised priority between the hooks of a scope, so the guard should cover hook calls only. On Linux the host restores the thread's niceness itself (`thread-priority` cannot read it back and used to leave a privileged thread at niceness 19).

The engine runs with wasmtime's concurrency support off (`Config::concurrency_support(false)`): the contract is synchronous, and the bookkeeping the `component-model-async` default adds was most of the cost of an empty call.

## Messages in bulk

`message` events carry a string and a byte list, so `on-events` allocates twice in guest memory for every one of them. Since 0.1.1 a mod may also export `guest-messages.on-messages`, which receives the distinct channel names, two `u32` header words per message (channel index, end offset) and one payload buffer; `mod-sdk` provides the trait (`mod_sdk::messages`), the `export_messages!` macro and an iterator over `(channel, payload)`. The host side is `MessageBatch` and `ModWorker::on_messages`. A mod without the export receives the same messages as `message` events through `on-events`.

## Interfaces

| Interface | Direction | Purpose |
| --- | --- | --- |
| `types` | shared | positions, states, events, errors |
| `world-access` | host → guest (import) | reading and batched modification of blocks of its own region, `send-to` |
| `components` | import | registration of mod components, batched reading/writing of state in the host |
| `block-components` | import | component values on blocks (0.2) |
| `commands` | import, permission | chat commands and replies (0.2) |
| `zones` | import, capability | zone rules and world zones (0.2) |
| `grids` | import, capability | moving grids (0.2) |
| `host-log` | import | logging with levels (rate-limited) |
| `guest` | mod export | `init` (declaration of systems and subscriptions), `on-events`, `run-system` |
| `guest-messages` | mod export, optional | `on-messages`: `message` events in bulk (since 0.1.1) |
| `guest-commands` | mod export, optional | `on-command` (0.2) |
| `guest-grids` | mod export, optional | `on-grid-events` (0.2); exporting it needs `moving_grids` |

## API design rules (mandatory for changes)

1. **Batching.** No function works with a single block or a single entity if it can be called for a list. Earlier VM measurements of primitive lists do not predict the cost of typed string events; the spike's end-to-end results and deviations are in [performance budgets](../process/performance-budgets.md#t0-07-measurements-2026-11-19).
2. **Target:** ≤ 1 µs per hook dispatch, ≤ 5 ns per event in a batch.
3. **State in the host.** The API does not encourage keeping the world in the mod's linear memory.
4. **Region.** Everything that reads or changes the world acts within the region; outside it — an `out-of-region` error, not a silent denial.
5. **Atomicity.** World changes from one call are applied together or not applied at all.
6. **No global time.** The mod receives the tick number from the host; the system clock is unavailable (test determinism).

## Versioning

- Semver of the package. A minor version only adds (new functions, new variants at the end). A major version may break.
- The engine supports the current and previous major (see [Previous major](#previous-major)).
- Any change to `wit/engine-api.wit` is a separate PR with updates to this document, `mod-sdk` and the test mod; a breaking change — with an ADR.

## Future interfaces (not in 0.2)

UI (menu and HUD widgets), render passes in WGSL (level 3), queries to global services (asynchronous), interfaces between mods (a mod exports its own WIT).
