# T3-00: Stage 3 backlog

## What was done

- `tasks/stage-3/`: eleven proposed tasks (T3-01 … T3-11) with dependencies, deliverables and exit checks: hook cost first, then the production host, mods in the server tick, SDK and API 0.2, `engine-cli`, client mods, mod sync, updater, registry, Microsoft login, exit measurement.
- `tasks/README.md`: the "Stage 3" table.
- `docs/open-questions.md`: question 28 (mod trust and the registry).
- Documents only; no code, so no tests or benchmarks were run.

## What went wrong

None.

## Issues encountered

- **Owner approval is needed before any stage 3 code.**
- T3-01: about 1 µs of the measured 2.27 µs hook is the per-call thread-priority elevation approved in T0-13, so the 1 µs budget needs that decision revisited (elevate once per tick, not per call). The 5 ns per event target looks unlikely for events with string payloads (308 ns today).
- T3-09 and T3-10 are blocked (open question 28, T0-10). The stage exit as written in the roadmap does not need them.
