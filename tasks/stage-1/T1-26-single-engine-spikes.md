# T1-26. Single engine spikes left after T1-25

- **Status:** todo
- **Depends on:** T1-25
- **Owner:** agent (cloud) for the investigation and fixes; owner's laptop for the re-run

## Goal

The full T1-25 laptop run ([full run](../../docs/research/t1-25-2026-11-28/full-after-fix.md)) left three frames over 33 ms that the engine itself caused, one each per 30 minutes. Find out what each one was, and remove it if it is main-thread work.

| Run | Frame | Phase | Time |
| --- | --- | --- | --- |
| Vega 10 fly, 16 chunks | 444342 | `generation` (loader tick on the main thread) | 51.1 ms |
| Vega 10 walk #1, 12 chunks | 345350 | `ticks` (one fixed tick) | 30.8 ms |
| GTX 1660 Ti walk, 12 chunks | 338593 | `prepare` (no batches, no light uploaded) | 31.6 ms |

## Specs

- [performance-budgets.md](../../docs/process/performance-budgets.md): Frame spike
- [T1-25](T1-25-frame-spike-attribution.md): the attribution, the bench route and `spikes-<time>.csv`

## Deliverables

- Finer counters inside the three phases: in `generation`, the columns inserted, meshes taken and jobs started; in `ticks`, physics against the collision cache and prediction; in `prepare`, buffer growth and reallocation. Written to `spikes-<time>.csv`, with no allocation per frame.
- A fix for each spike that is engine work, with a before/after benchmark. A spike shown to be the OS preempting the thread is documented, not fixed.
- A laptop re-run: `scripts\stage1_exit.ps1 -Mode fly -Runs 1` and one walk run.

## Acceptance criteria

- [ ] Each of the three spikes is explained by a finer counter or shown to be outside the engine.
- [ ] The engine causes found are fixed, each with a before/after number.
- [ ] A 30 min fly run at 16 chunks on the Vega 10 with no engine-caused frame over 33 ms.

## Out of scope

Driver and power-state pauses, and vsync pacing on switchable graphics.
