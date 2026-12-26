# T3-04: Mod SDK for Rust and API 0.2

## What was done

- **Contract (`wit/`).** `engine:api@0.2.0` adds `block-components`, `commands` (`[permissions] commands`), `zones` (capability `zones`), `grids` (capability `moving_grids`; the WIT part of T4-04) and the optional exports `guest-commands` and `guest-grids`. 0.1.1 is frozen in `wit/v0.1`.
- **Host (`crates/modhost`).** Implements the new interfaces as per-hook transactions with limits on effects, commands and reply length. Links 0.1 components against the frozen contract (`previous.rs`). Grants the two capabilities and the permission. `crates/world` accepts `api` for 0.2.0 and 0.1.1.
- **SDK (`crates/mod-sdk`, `crates/mod-sdk-macros`).** `#[mod_init]`, `#[derive(Component)]`/`#[replicate]`, typed events and messages, systems with one typed query (changed rows written back in one call), batched block writes, commands. Zones and grids are used through the raw bindings.
- **Server (`crates/server`).** Block component values are saved and follow their columns (`MODDATA2`, reads `MODDATA1`). Chat commands of mods run in the player's region at the next tick. Replies, zone changes and grid block changes, assembly and disassembly apply between ticks; forces and torques go to the region's grids. Grid events are delivered at a following tick.
- **Example (`mods/examples/copper_pipes`).** The example of `writing-mods.md`, which now shows the real SDK code. It is in no build.
- **Tests.** `crates/server/tests/sdk.rs`, headless: `copper_pipes` passes water down, keeps it over a restart and answers `/pipes`; a test mod (`hello`, feature `world-probe`) defines and removes a zone that blocks a player's edit, and assembles, lifts, turns, edits and disassembles a grid. `crates/modhost/tests/production.rs` loads a committed component built against 0.1 (`tests/fixtures/hello-api-0.1.wasm`, built from the `hello` example before any change).
- **CI and docs.** A `wasm-tools component wit` step for both contracts; `wasm-api.md`, `mod-manifest.md`, `writing-mods.md`, open question 51, ADR-0026 (Proposed), task statuses (T3-04 and T4-04 done).

Checks, on a shared cloud VM, one run each: `cargo fmt --all`; `cargo clippy --workspace --all-targets` with `RUSTFLAGS="-D warnings"`; `cargo test -p server -p modhost -p world -p mod-sdk -p mod-sdk-macros`; `wasm-tools` 1.264.0 on both WIT files. Tests of the other crates were not run. No benchmarks were run, so there are no performance numbers for this task; the CI step has not run on a CI runner yet.

## What went wrong

- A guest using the SDK failed to link (`undefined symbol: memcmp`); `mod-sdk/build.rs` now links libc. The component still imports only `engine:api`.
- A first macro-based conversion of functions into systems was abandoned for a `Query` type that writes back when dropped.
- The first version of the WIT comment on `force` said world axes, while the simulation takes forces in the grid frame. The comment now matches the simulation.

## Issues encountered

- **Deviation: previous major.** `wasm-api.md` said the host would support it "via an adapter component". It is done with a second set of host bindings instead, since 0.1 is a subset of 0.2; the document is updated. No ADR says otherwise.
- **Process:** `wasm-api.md` asks for WIT changes in a separate PR. Here it is a separate first commit of the task, not a separate PR.
- **Guest allocator.** A mod must be `no_std` and export `cabi_realloc` (`unsafe`), which ADR-0012 allows only in the `hello` example. `copper_pipes` includes that file by path, so no new `unsafe` was written, but a mod outside the repository has to copy it. ADR-0026 (Proposed) moves it into the SDK and needs the owner's decision.
- **Open question 51:** every player may run a mod's commands. Question 29 (typed events) and 31 (anchoring of values) keep their "For now" values.
- New dependencies: `spin` (the SDK's app state in a `no_std` guest), `syn`, `quote`, `proc-macro2` (the derive and attribute macros).
- Limits of this version:
  - A system takes at most one query. Zones and grids have no typed SDK wrappers.
  - `impact` is sent only for fragile blocks that break. `sleep`/`wake` are detected per region, so a change that coincides with a change of region is not reported.
  - Breaking a block does not remove its component values; the mod does.
  - `entity-damaged` is still never sent (no damage in the engine).
  - A command's help text is stored but shown nowhere.
  - `set-blocks` on a grid stops at the first refused block, leaving the earlier ones changed.
- Client-side mods are out of scope (T3-06).
