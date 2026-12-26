# Test run

- Time: 2026-12-26 18:17:31Z
- Machine: laptop
- Branch: autopilot at `709d6075ce62`; installed game `709d6075ce62`
- OS: windows x86_64
- CPU: AMD64 Family 23 Model 24 Stepping 1, AuthenticAMD
- Logical cores: 8
- Memory: 13.9 GiB
- GPU: NVIDIA GeForce GTX 1660 Ti (DiscreteGpu, Dx12, driver 32.0.15.5597)
- Rust: rustc 1.97.1 (8bab26f4f 2026-07-14)


**Result:** 4 of 635 tests failed (6 ignored), 2290 s

| Binaries | Passed | Failed | Ignored | Time |
| --- | --- | --- | --- | --- |
| 100 | 631 | 4 | 6 | 2290 s |

## Failing binaries

- `cargo test -p render --test reference_scene`
- `cargo test -p server --test determinism`
- `cargo test -p server --test join`
- `cargo test -p sim --lib`

## Failing tests

### `screen_space_occlusion_has_golden_images_per_quality`

```text

thread 'screen_space_occlusion_has_golden_images_per_quality' (8276) panicked at crates\render\tests\reference_scene.rs:1907:9:
overview: strength 0 changes the image
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
```

### `scripted_route_matches_the_golden_hash`

```text
route hash 0x03e3da37, final DVec3(127.7, 68.0, -20.254061220786447)

thread 'scripted_route_matches_the_golden_hash' (17200) panicked at crates\server\tests\determinism.rs:105:5:
assertion `left == right` failed: the simulation changed (debug and release must agree)
  left: 65264183
 right: 386747741
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
```

### `nearest_columns_arrive_within_a_second_under_loss`

```text
nearest 3x3 columns at 2% loss, RTT 100 ms: 1.2015841s

thread 'nearest_columns_arrive_within_a_second_under_loss' (20036) panicked at crates\server\tests\join.rs:172:5:
nearest 3x3 took 1.2015841s, budget is 1 s
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
```

### `physics::tests::default_profile_trace_is_unchanged`

```text

thread 'physics::tests::default_profile_trace_is_unchanged' (7280) panicked at crates\sim\src\physics.rs:991:9:
assertion `left == right` failed: got 0xf68aed0ec34dbd89
  left: 17765272327778319753
 right: 1968797428842683798
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
```

The full output is in `cargo-test.log` next to this file.
