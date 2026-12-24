# T3-04. Mod SDK for Rust and API 0.2

- **Status:** todo
- **Depends on:** T3-03
- **Owner:** agent (cloud)

## Goal

The API mod authors write against: what [writing-mods.md](../../docs/modding/writing-mods.md) promises, and the interfaces the stage 4 engine work waits for.

## Deliverables

- `mod-sdk`: `mod_init`, typed components, typed events, systems, batched world writes, on top of the generated bindings.
- WIT additions, each behind its capability or permission: commands, zones ([zones.md](../../docs/modding/zones.md)), moving grids (the WIT part of T4-04).
- Version handling: the host accepts the current and previous major ([wasm-api.md](../../docs/modding/wasm-api.md)).

## Acceptance criteria

- [ ] The `copper_pipes` example of writing-mods.md builds and passes its test on a headless server.
- [ ] `wasm-tools component wit` passes in CI; a mod built against 0.1 still loads.

## Out of scope

Generation stages and movement abilities as WASM (ADR-0013): separate tasks once a mod needs them. UI and render passes.
