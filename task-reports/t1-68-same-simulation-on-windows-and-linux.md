# T1-68: the same simulation on Windows and Linux

## What was done

- **Cause.** The player step took the view direction with `f64::sin_cos`
  (`crates/sim/src/physics.rs`), which calls the system libm: glibc and the
  Windows C runtime differ in the last bits for some arguments, and the state
  hash sees every bit. Evidence on Linux: with only that line put back to `std`,
  the route hashes to the old golden `0x170d4d5d`; with `libm::sincos` it
  hashes to `0xcc2f134a`. The other changes below do not move this hash.
- World generation on the route (classic engine) uses no libm function: the
  `noise` Perlin and its seeded permutation table are plain arithmetic. No
  hash map is iterated on the route.
- `libm = "0.2"` added to `[workspace.dependencies]` (already in the lock file
  through Rapier; pure Rust). Used for every other platform-dependent call on
  the simulation side: the fly speed power (`netcode::input`), walker yaw, test
  entity spiral, grid send range and canopy `exp` in `server`, rider yaw and
  drag area in `sim::grids`, the bot fixture. `powi(2)` became `x * x`.
  Client and server share these functions (`sim`, `netcode`).
- Guard: `clippy.toml` with `disallowed-methods` in `sim`, `netcode`, `server`,
  `worldgen`, `world` (float libm functions and, where glam is used, its
  trigonometric constructors). Test modules whose values need not agree across
  platforms allow the lint; the grid golden scenario now builds its rotation
  with `libm`.
- Golden values updated, both only because of the sine and cosine: the server
  route `0x170d_4d5d` → `0xcc2f_134a` (checked in debug and release) and the
  `sim` trace `default_profile_trace_is_unchanged` `0x1b52_92d4_94de_dd96` →
  `0x72fc_3c0f_c148_78a1`.
- Tests on the cloud VM (x86_64 Linux, one run, release): `sim`, `netcode`,
  `server`, `world`, `worldgen`, `light`, `client`; `sim` with
  `moving_grids`; `render --test reference_scene` (golden images pass). Clippy
  with `-D warnings` on the touched crates.

## What went wrong

The first clippy run with the guard failed on test code that uses `std`
trigonometry; handled as above.

## Issues encountered

- **Not verified on Windows** (none available). The owner runs the two commands
  in the task file; both must print `0xcc2f134a`. The diagnosis of the Windows
  value itself is by reasoning: it cannot be reproduced on Linux.
- `noise::SuperSimplex` (rivers of the `climate` engine, not on this route)
  uses `powi(4)`. With a constant exponent the compiler expands it to
  multiplications, but Rust does not promise that. There is no golden test of
  the `climate` engine across platforms; a follow-up could add one.
- `glam` is built with `std` math. The simulation calls none of its
  trigonometry (the guard keeps it so); its `libm` feature was not enabled, so
  client rendering math is unchanged.
- Rapier already runs with `enhanced-determinism`.
