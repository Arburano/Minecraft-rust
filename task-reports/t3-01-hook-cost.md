# T3-01: Mod hook cost

Task: [tasks/stage-3/T3-01-hook-cost.md](../tasks/stage-3/T3-01-hook-cost.md), cloud part. Date: 2026-12-26.

## What was done

**Profile** (table in [performance budgets](../docs/process/performance-budgets.md#t3-01-measurements-2026-12-26)). An empty hook had two large parts: the thread-priority system calls (≈ 2.1 µs on the VM) and wasmtime's concurrency bookkeeping (≈ 370 of the 420 ns of an empty component call), which the `component-model-async` default feature turns on although the contract is synchronous. Epoch setup, the empty transaction, `Instant::now` and the watchdog counter are tens of nanoseconds. For events, a `message` cost ≈ 125 ns against ≈ 18 ns for a variant with no string or list: the difference is the two guest allocations (`cabi_realloc` calls from the host) and their frees.

**Changes** (`crates/modhost`, `wit/`, `crates/mod-sdk`, `mods/examples/hello`):

- `ModHost::hook_scope()` returns a guard that raises the thread's priority once for a run of hooks; calls inside do not touch it. Calls outside a scope behave as in T0-13, so the overrun guarantee does not depend on the caller. The server has no mod hooks yet: T3-03 should hold the guard around a tick's hooks.
- `Config::concurrency_support(false)`.
- Linux: priority is now raised and restored through niceness (`rustix`, already in the dependency tree; no `unsafe`).
- `engine:api` 0.1.1, additive: the optional export `guest-messages.on-messages(channels, headers, payload)`. Host side `MessageBatch` and `ModWorker::on_messages`, which falls back to `on-events` for a mod without the export; guest side `mod_sdk::messages`. A component built against 0.1.0 (the hello mod from before this change) loaded and ran on the new host (`examples/hello`, manual check).
- `interruption_latency` takes `MODHOST_LATENCY_SCOPE`; new benches `empty_run_system_in_scope`, `on_messages_1000`, `push_and_on_messages_1000`.

**Numbers** (cloud VM, 4 vCPU, KVM; 3 runs per side, idle machine; laptop not measured):

| | Before | After | Budget |
| --- | --- | --- | --- |
| Empty hook, inside a scope | — | 0.159 µs | ≤ 1 µs: met |
| Empty hook, outside a scope | 3.35 µs | 1.30 µs | over (the system calls) |
| `message`, `on-messages` | — | 3.9 ns | ≤ 5 ns: met |
| `message`, `on-events` | 133 ns | 129 ns | over |
| Typed event, `on-events` | ≈ 18 ns | ≈ 18 ns | over: open question 29 |

Interruption latency did not get worse on the idle VM: quiet p99 0.303–0.310 ms before, 0.304–0.312 ms after (0.314–0.337 ms in a scope); with all vCPUs busy 0.269–0.283 ms before, 0.267–0.284 ms after.

**Tests:** new unit tests (message batch layout; niceness restored by a call and by nested scopes, Linux) and integration tests (the guest sees the same messages through `on-messages`; a mod without the export gets `on-events`; hooks in a scope commit and are still interrupted). `cargo test --release -p modhost` passed (19 tests, 1 ignored).

## What went wrong

- **A bug from T0-13 on Linux.** `thread-priority` reports a normal thread's priority as 0 and "restoring" it sets niceness 19, so a privileged process (root, as here) left the worker thread at the lowest priority after every hook. Unprivileged processes were not affected, because raising fails and nothing is restored. Windows, where T0-13 was measured, is not affected. Found with `strace`; fixed and covered by a test. The "before" numbers on this VM include that behaviour.
- The first quiet latency round shared the machine with another agent's release build and one "after" run showed p99 0.73 ms. It was repeated on the idle machine (3 more runs per binary); both rounds are reported.

## Issues encountered

- **Still over budget, and what it would cost.** (1) A hook outside a scope costs 1.30 µs, about 1.1 µs of it the priority system calls; the budget is met only by callers that use the scope, which the server will in T3-03. (2) The typed events cost ≈ 18 ns each; 5 ns needs a packed encoding of every event kind, a second additive export and a WIT that no longer types those events. Left to the owner as open question 29. (3) Filling a `MessageBatch` on the host costs ≈ 10 ns per message on top of delivery; the old benchmark did not count building its events either, so the 3.9 ns is the like-for-like figure.
- A scope keeps the thread at raised priority between hooks, not only during them: a wider scope than the run of hooks would raise engine work too. T0-13's per-call approval was for guest calls, so T3-03 should keep the scope tight.
- The WIT version is 0.1.1 (semver-compatible for 0.x, so wasmtime links 0.1.0 guests). `docs/modding/wasm-api.md` asks for WIT changes as a separate PR; here it is a separate commit.
- Not run: `wasm-tools component wit` (the tool is not installed here; both bindgen sides parse the WIT in the build), the laptop benchmarks and latency runs, the epoch cost (unchanged code).
