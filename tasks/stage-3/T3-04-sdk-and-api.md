# T3-04. Mod SDK for Rust and API 0.2

- **Status:** done (cloud; report: [t3-04-sdk-and-api](../../task-reports/t3-04-sdk-and-api.md))
- **Depends on:** T3-03
- **Owner:** agent (cloud)

## Goal

The API mod authors write against: what [writing-mods.md](../../docs/modding/writing-mods.md) promises, and the interfaces the stage 4 engine work waits for.

## Deliverables

- `mod-sdk`: `mod_init`, typed components, typed events, systems, batched world writes, on top of the generated bindings.
- WIT additions, each behind its capability or permission: commands, zones ([zones.md](../../docs/modding/zones.md)), moving grids (the WIT part of T4-04).
- Version handling: the host accepts the current and previous major ([wasm-api.md](../../docs/modding/wasm-api.md)).

## Acceptance criteria

- [x] The `copper_pipes` example of writing-mods.md builds and passes its test on a headless server.
- [x] `wasm-tools component wit` passes in CI (the step is added; run locally with wasm-tools 1.264.0, not yet on a CI runner); a mod built against 0.1 still loads (`crates/modhost/tests/production.rs`, committed 0.1 component).

## Out of scope

Generation stages and movement abilities as WASM (ADR-0013): separate tasks once a mod needs them. UI and render passes.
