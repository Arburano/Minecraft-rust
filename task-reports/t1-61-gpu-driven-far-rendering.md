# T1-61. GPU-driven far rendering (report, task still in progress)

## What was done

- Design: `docs/architecture/lod.md`, "GPU-driven far rendering".
- `lod::traversal`: the CPU reference selection of height tiles by screen-space error, with 4 unit tests (pass on the VM). The client does not use it yet, so the game is unchanged.

No benchmarks: nothing on the render path changed.

## What went wrong

None.

## Issues encountered

- Far meshes are not indexed, so the indirect draws are `multi_draw_indirect`, not the indexed form the task file names.
- The rule needs ancestor tiles resident, which today's ring requests do not keep (at most about 1/3 more tiles; not measured).
- Left: a before measurement of the far pass's CPU time, the selection wired into `FarView` and `LodRenderer`, the GPU passes and their comparison test, the fallback, the "detail" setting, voxel squares, translucent far geometry, `render-graph.md` and `performance-budgets.md`.
