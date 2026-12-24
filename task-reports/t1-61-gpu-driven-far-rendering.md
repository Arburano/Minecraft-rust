# T1-61. GPU-driven far rendering (report, task still in progress)

## What was done

- Design: `docs/architecture/lod.md`, "GPU-driven far rendering".
- `lod::traversal`: the CPU reference selection of height tiles by screen-space error, with 4 unit tests (pass on the VM). The client does not use it yet, so the game is unchanged.

Second session (2026-12-23):

- `render::far::LodRenderer::set_selected`: draws only the given tiles; the culling is now a pure function with a unit test. The game does not call it, so what it draws is unchanged.
- `client` example `far_cpu`: far pass CPU time, rings against the CPU selection, at far view 256 / 512 / 1,024. Numbers (cloud VM, lavapipe, 400 frames, 2–3 runs) are in `lod.md` and `performance-budgets.md`.
- `far_preview` with `SELECT=1` draws the selection; no holes or visible level borders at two cameras (seed 2026, far view 256). Not checked while moving.
- `render` far tests: 5 pass.

Third session (2026-12-24):

- `Selection::wanted` and the client's selection mode (`FarView::set_selection`, `Session::set_far_selection`; `view` passes the selection to `set_selected`). Off by default.
- The setting `far_detail` (en, uk; Advanced graphics page), checked in the Ukrainian menu preview. `client` lib 62 and bin 20 tests pass. Not tried in a running game.
- Tests (cloud VM): `lod` 38 pass, `client` lib 61 pass; clippy `-D warnings` on `lod`, `client`, `render` clean. A new client test checks no holes or overlaps at sampled points while tiles arrive and the player moves. No new timings; no in-game look.
- Known: while one child of a tile is missing, the whole tile is drawn coarse again, although finer tiles under its other children stay loaded.

## What went wrong

`far_preview` passed a normal projection to a pass that needs reversed depth, so the farthest surface won and tile skirts showed as dark walls on flat water (in the ring picture too). Fixed; the game was not affected.

## Issues encountered

- Far meshes are not indexed, so the indirect draws are `multi_draw_indirect`, not the indexed form the task file names.
- The rule needs ancestor tiles resident, which today's ring requests do not keep (at most about 1/3 more tiles; not measured).
- The CPU selection costs more than the rings (up to about 80 µs more), and the whole far pass is only 0.1–0.2 ms of CPU at 1,024 chunks on the VM. The GPU path has little CPU time to win on this evidence; the owner may want to drop it after laptop numbers.
- A third benchmark run was stopped part-way because it was slow on the VM (reason not found).
- Left: the selection wired into `FarView`, the GPU passes and their comparison test, the fallback, the "detail" setting, voxel squares, translucent far geometry, `render-graph.md` and `performance-budgets.md`.
