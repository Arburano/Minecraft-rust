# T3-01. Mod hook cost: dispatch ≤ 1 µs with epoch

- **Status:** needs-owner (laptop run; open question 29) — cloud part done, [report](../../task-reports/t3-01-hook-cost.md)
- **Depends on:** T0-07, T0-13
- **Owner:** agent (cloud) + laptop run

## Goal

Bring the hook budgets of [performance-budgets](../../docs/process/performance-budgets.md) (dispatch ≤ 1 µs, event in a batch ≤ 5 ns) back within reach before the mod API grows on top of the host. Measured today (bare metal, T0-07/T0-13): 2.27 µs per empty hook, about 1 µs of which is the per-call thread-priority elevation the owner approved in T0-13, and 308 ns per event with a string payload.

## Deliverables

- A profile of the empty hook and of an event batch: how much each part costs (priority syscalls, epoch setup, transaction, canonical ABI).
- Priority elevation once per run of hooks (a tick's scope) instead of once per call, keeping the T0-13 overrun guarantee; other cuts the profile justifies.
- Event batches without per-event allocation (numeric channels or one shared payload buffer). A change to `wit/engine-api.wit` follows [wasm-api.md](../../docs/modding/wasm-api.md), "Versioning".

## Acceptance criteria

- [ ] `cargo bench -p modhost` before and after on the same machine; numbers in performance-budgets with the machine and run count. *Done on the cloud VM; the laptop run is left.*
- [ ] The interruption latency run of T0-13 does not get worse (quiet and loaded p99). *Same on the cloud VM; the laptop run is left.*
- [x] If 1 µs or 5 ns stays out of reach, the report says what it would cost, and the budget question goes to the owner (AGENTS.md, "When to stop").

## Laptop run (owner)

On the T0-13 laptop, with heavy applications closed:

```text
git checkout a181b4d
cargo bench -p modhost --bench hooks -- --sample-size 30 --warm-up-time 1 --measurement-time 3 --save-baseline before
git checkout <branch with T3-01>
cargo bench -p modhost --bench hooks -- --sample-size 30 --warm-up-time 1 --measurement-time 3 --baseline before
research\modhost\run-latency.cmd <date> "<machine>"
set MODHOST_LATENCY_SCOPE=1
cargo test -p modhost --release --test interruption_latency -- --ignored --nocapture
```

`cpu_load` in a second terminal for the last command gives the loaded run inside a scope.

## Out of scope

Production permissions and manifests (T3-02).
