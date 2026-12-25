# T2-09. Stage 2 exit measurement

- **Status:** needs-owner (harness done; owner: run it on the 8-core machine and record the exit decision; [report](../../task-reports/t2-09-stage-2-exit-measurement.md))
- **Depends on:** T2-01 … T2-08, T2-10
- **Owner:** agent writes the harness, owner's machine runs it

## Goal

The roadmap exit for stage 2: **200 bots on one node (8 cores), tick ≤ 25 ms p99, ≤ 50 kbit/s per player** in steady state (no chunk streaming, ≤ 20 moving entities nearby), and the measured capacity of a single region. Results go to `docs/research/stage-2-exit-YYYY-MM-DD/`, and the owner records the exit decision.

## Next step (owner)

Run `cargo run -p client --release --bin stage2-exit` on the 8-core machine, commit the results folder and record the exit decision. See [stage-2-exit-harness.md](../../docs/research/stage-2-exit-harness.md).
