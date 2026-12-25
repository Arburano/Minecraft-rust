# Research

Materials from which the PRD and ADRs grew (November 2026).

| File | What it is | Language |
| --- | --- | --- |
| [optimization-search.md](optimization-search.md) | Web research on voxel game optimization approaches, with references | English |
| [optimization-tests.md](optimization-tests.md) | Benchmark results from `research/bench` (VM 2 vCPU, ±30%) | English |
| [optimization-analysis.md](optimization-analysis.md) | Analysis and recommendations (the same as PRD §13) | English |
| [job-scheduler-2026-11-15.md](job-scheduler-2026-11-15.md) | T0-02 job scheduler overhead (VM 4 vCPU, ±30%) | English |
| [net-quic-spike-2026-11-19.md](net-quic-spike-2026-11-19.md) | T0-11 QUIC transport spike: 3×3 columns and delta latency under 2% loss / RTT 100 ms, BBR vs Cubic (VM 4 vCPU, ±30%) | English |
| [review-budget.py](review-budget.py) | Reviewer calculations: memory, VRAM, traffic, login time | Python |
| [external-projects-review-2026-11-26.md](external-projects-review-2026-11-26.md) | What to borrow from Horizon, mc.rs, Folia, Paper, FerrumC, Pumpkin, Iris; non-cubic world lessons; where each item went | English |
| [moving-structures-review-2026-11-27.md](moving-structures-review-2026-11-27.md) | How Create: Aeronautics and Sable do moving structures; what we take (ADR-0019) | English |
| [voxelcore-review-2026-11-29.md](voxelcore-review-2026-11-29.md) | VoxelCore (C++/Lua voxel engine): fit against the PRD, why we continue our own engine, ideas we take (T1-27, T1-17) | English |
| [stage-0-exit-2026-11-21.md](stage-0-exit-2026-11-21.md) | Stage 0 exit review (T0-17) | English |
| [stage-1-exit-2026-11-28.md](stage-1-exit-2026-11-28.md) | Stage 1 exit review (T1-20); laptop runs in [stage-1-exit-2026-11-27/](stage-1-exit-2026-11-27/summary.md) | English |
| [stage-2-exit-harness.md](stage-2-exit-harness.md) | How to run and read the stage 2 exit measurement (T2-09) | English |
| [gpu/README.md](gpu/README.md) | T0-06 capability probe and B/C quad benchmark; human hardware run instructions | English |

Rules:

- Put new measurements here as separate files `<topic>-<date>.md`, describing the machine, versions and methodology.
- GPU capability dumps (task T0-06) go in `gpu/`.
- If a new measurement changes a target, update `docs/process/performance-budgets.md` and the PRD.
