# T1-69: flaky relight in `client --test edit`

## What was done

- **Cause (a bug in `light`, not in the test).** The first snapshot pass of a
  `LightUpdates` queue created its reusable snapshot with
  `snapshot_from_world(..., import = true)`, which loads the whole 3×3×3 box
  and freezes the layer around it: that reads columns **two** away from the
  edit. The result was thrown away at once by the real, smaller load. The test
  waits only for the columns within radius 2 to be ready, so column −3 (two
  away from the edits at −1) is usually, not always, lit by then; when it is
  not, `process_light` returns `NotLit`.
- **Fix** (`crates/light/src/world_light.rs`): the snapshot starts empty. The
  "should not happen" retry now extends the box only down to the bottom (not to
  the whole snapshot, which would read two columns away as well).
- **Regression test** `edits_need_only_the_neighbor_columns_lit`
  (`crates/light/tests/world_light.rs`): only the 3×3 columns are lit; it fails
  without the fix with `NotLit(SectionPos { x: -2, .. })` and passes with it.
- The client test's failure message now prints the error, the pending edits and
  the lit columns. Its checks are unchanged.
- Reproduction on the cloud VM (4 vCPU): with the light of columns (−3, −1) and
  (−1, −3) removed before relighting (temporary edit), the client test fails
  without the fix (`section SectionPos { x: -3, y: 3, z: -1 } has no light
  yet`) and passes with it. With the fix, 200 runs of the test binary with four
  CPU burners alongside: 0 failures. The original flake itself was not caught
  by looping.
- The fix also removes one wasted full snapshot load per queue's first pass
  (not benchmarked).

## What went wrong

A first script edit of `world_light.rs` was not written to the file, so the
"with fix" run failed like the one without; noticed, applied, rerun.

## Issues encountered

- In the game `Session::update` ignores the error of `process_light`; the edits
  of the failed pass were already taken off the queue, so their relight was
  lost. The fix removes this way of failing; the silent `.ok()` stays and could
  get a log line in a follow-up.
- **Suspected, not verified:** the persistent light window (T1-34) reverts
  pending edits to their old properties when it loads a column. If such an edit
  is then relit by the snapshot path and changes no light in that column, the
  column's version does not move and the window would keep the old opacity.
  Worth a test in a follow-up.
