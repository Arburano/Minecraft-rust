# T3-02. Production mod host: manifest, permissions, budgets, cache

- **Status:** done (cloud VM numbers; report: [t3-02-production-host.md](../../task-reports/t3-02-production-host.md))
- **Depends on:** T3-01, T1-24
- **Owner:** agent (cloud)

## Goal

Turn the T0-07 spike in `modhost` into the host the server loads mods with: `mod.toml` with code, permissions, budgets and a compilation cache.

## Deliverables

- `mod.toml` `[wasm]`, `[permissions]`, `[budget]`, `[[component]]` ([mod-manifest.md](../../docs/modding/mod-manifest.md)) parsed and validated together with the existing `world::modset` resolution.
- The linker gives a component only the imports its permissions and the build's capabilities allow (ADR-0018 rule 5); a clear error otherwise.
- Soft budget (warning) and hard budget (epoch), memory limit per mod; a mod that keeps failing is disabled with a message.
- One instance per worker thread, pooled (ADR-0006); compiled components cached on disk, keyed by the component hash and the Wasmtime version.

## Acceptance criteria

- [x] Tests: a missing permission fails at link time; over-budget, trapping and memory-hungry mods are disabled without breaking others.
- [x] Cold start of a mod with a warm cache ≤ 50 ms, measured (bench `modhost_cold_start`): 0.60–0.64 ms, 3.5–3.8 ms with a new engine (VM; [performance budgets](../../docs/process/performance-budgets.md#t3-02-measurements-2026-12-26)).

## Out of scope

Running inside server ticks (T3-03).
