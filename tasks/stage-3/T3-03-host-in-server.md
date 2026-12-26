# T3-03. Mods in the server tick

- **Status:** done — [report](../../task-reports/t3-03-host-in-server.md)
- **Depends on:** T3-02, T2-06
- **Owner:** agent (cloud)

## Goal

The server runs mod systems and events inside region ticks. A hung or broken mod does not stop the server (stage 3 exit criterion).

## Deliverables

- Declared systems run in their phase and `every-n-ticks`; events are collected per tick and delivered in batches.
- `world-access` against the ticking region only (ADR-0008), writes applied atomically; `send-to` delivered next tick, across region merges and splits.
- `components` stored in the ECS, saved with the world and restored; a removed mod's data is kept, not dropped.
- Hot reload of a `.wasm` on the running server with state kept; `/profile mods` numbers per mod and region.

## Acceptance criteria

- [x] An integration test with a headless server: a test mod changes blocks and keeps a counter over save and load. (`crates/server/tests/mods.rs`)
- [x] A test mod with an infinite loop: ticks continue, the mod is disabled, players stay connected. (Same file.)
- [x] Tick time with 0 and with the test mods, measured; no `Mutex`/`RwLock` around the world; no new allocations in the tick without mods. ([performance budgets](../../docs/process/performance-budgets.md#t3-03-measurements-2026-12-26); VM, laptop not measured.)

## Out of scope

Client-side mod code (T3-06).
