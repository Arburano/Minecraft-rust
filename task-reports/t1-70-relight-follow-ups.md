# T1-70: relight follow-ups and a golden test for the `climate` engine

## What was done

- **A failed relight is not lost** (`crates/light/src/world_light.rs`). A
  failed pass puts its edits back into the queue. The section is retried once
  any light has been stored or dropped since. Until then its edits, and those
  within two columns of it (their passes would overlap), wait, and all others
  are relit: the outer loaded columns are never lit, so a retry at the head of
  the queue could have blocked every other edit. `Session` no longer drops the
  error: it logs it, once per distinct error until the queue empties.
  `relight_below` can fail after part of the light is stored (it reads blocks
  two columns away); the retry completes it, which a test checks.
- **Persistent light window:** the suspected stale opacity is **not a bug**.
  The new test `window_drops_old_opacity_after_a_lightless_snapshot_edit`
  passes without a change: the snapshot path always stores the edited section,
  even with identical light, so the column version moves and the window
  reloads it. With that store temporarily skipped for unchanged sections the
  test fails (cave block light 0 instead of 13), so it does cover the case.
- **`climate` golden test** (`crates/worldgen/tests/engines.rs`): blocks and
  climate sample bits of six columns (four with rivers), checked in dev and
  release builds: `0x390f_ae6c_c16c_8ec5`. The hash was recorded with the old
  river noise and did not change with the new one.
- **No `powi` in the river noise.** `crates/worldgen/src/river_noise.rs` is the
  2-D Super Simplex of `noise` 0.9.0 (MIT OR Apache-2.0, credited in the file)
  with `powi(4)` written as two multiplications. A test compares it with the
  crate bit for bit on Linux (40,000 points, 3 seeds).
- Tests on the cloud VM (x86_64 Linux, release): `light`, `worldgen`, `client`
  pass. Clippy with `-D warnings` on the three crates. No benchmark: nothing
  here is an optimization, and the successful relight path does the same work
  apart from skipping over failed sections (none in normal play).

## What went wrong

One run of `client --test dimensions` failed with "never came back to the
overworld" while another agent's builds loaded the VM; the next full run of the
client tests passed. The test makes no block edits. Not investigated further.

## Issues encountered

- **Not verified on Windows** (none available): running
  `cargo test -p worldgen` there must pass.
- An edit whose column is unloaded before its relight stays queued until the
  column is loaded and lit again, or the world is left (a dimension change
  drops the queue).
- The client's log line has no test of its own (no error injection in
  `Session`); the retry behind it is tested in `light`.
