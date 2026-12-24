# T3-01. Mod hook cost: dispatch ≤ 1 µs with epoch

- **Status:** todo
- **Depends on:** T0-07, T0-13
- **Owner:** agent (cloud) + laptop run

## Goal

Bring the hook budgets of [performance-budgets](../../docs/process/performance-budgets.md) (dispatch ≤ 1 µs, event in a batch ≤ 5 ns) back within reach before the mod API grows on top of the host. Measured today (bare metal, T0-07/T0-13): 2.27 µs per empty hook, about 1 µs of which is the per-call thread-priority elevation the owner approved in T0-13, and 308 ns per event with a string payload.

## Deliverables

- A profile of the empty hook and of an event batch: how much each part costs (priority syscalls, epoch setup, transaction, canonical ABI).
- Priority elevation once per run of hooks (a tick's scope) instead of once per call, keeping the T0-13 overrun guarantee; other cuts the profile justifies.
- Event batches without per-event allocation (numeric channels or one shared payload buffer). A change to `wit/engine-api.wit` follows [wasm-api.md](../../docs/modding/wasm-api.md), "Versioning".

## Acceptance criteria

- [ ] `cargo bench -p modhost` before and after on the same machine; numbers in performance-budgets with the machine and run count.
- [ ] The interruption latency run of T0-13 does not get worse (quiet and loaded p99).
- [ ] If 1 µs or 5 ns stays out of reach, the report says what it would cost, and the budget question goes to the owner (AGENTS.md, "When to stop").

## Out of scope

Production permissions and manifests (T3-02).
